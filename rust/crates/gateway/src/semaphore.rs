//! Port of `open-sse/services/accountSemaphore.js`: how many requests one
//! account may run at once.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::oneshot;
use vr_core::js::{Value, J};
use vr_core::obj;

pub const TIMEOUT_MS: u64 = 30_000;
pub const MAX_QUEUE: f64 = 20.0;

struct Gate {
    running: usize,
    max: f64,
    queue: VecDeque<(u64, oneshot::Sender<()>)>,
}
impl Gate {
    fn drain(&mut self) {
        while (self.running as f64) < self.max
            && let Some((_, waiter)) = self.queue.pop_front()
        {
            if waiter.send(()).is_ok() {
                self.running += 1;
            }
        }
    }
}
#[derive(Default)]
struct Inner {
    gates: HashMap<String, Gate>,
    next: u64,
}
#[derive(Default)]
pub struct Semaphore(Mutex<Inner>);

/// The account is busy and the queue is full, or the wait took too long.
#[derive(Debug)]
pub struct Busy;

/// A running request; dropping it lets the next one in.
pub struct Permit {
    sem: Arc<Semaphore>,
    key: String,
}
impl Drop for Permit {
    fn drop(&mut self) {
        self.sem.release(&self.key);
    }
}
struct Waiter<'a> {
    sem: &'a Arc<Semaphore>,
    key: &'a str,
    id: u64,
    done: bool,
}
impl Drop for Waiter<'_> {
    /// Leaves the queue; a slot given to a request that has gone is passed on.
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let mut s = self.sem.lock();
        let Some(gate) = s.gates.get_mut(self.key) else { return };
        let before = gate.queue.len();
        gate.queue.retain(|(id, _)| *id != self.id);
        if gate.queue.len() == before {
            drop(s);
            self.sem.release(self.key);
        }
    }
}

impl Semaphore {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
    fn release(&self, key: &str) {
        let mut s = self.lock();
        if let Some(gate) = s.gates.get_mut(key) {
            gate.running = gate.running.saturating_sub(1);
            gate.drain();
            if gate.running == 0 && gate.queue.is_empty() {
                s.gates.remove(key);
            }
        }
    }

    pub async fn acquire(self: &Arc<Self>, key: &str, max: f64, max_queue: f64, wait_ms: u64) -> Result<Permit, Busy> {
        let permit = || Permit { sem: self.clone(), key: key.to_owned() };
        let (id, rx) = {
            let mut s = self.lock();
            s.next += 1;
            let id = s.next;
            let gate = s.gates.entry(key.to_owned()).or_insert_with(|| Gate { running: 0, max, queue: VecDeque::new() });
            gate.max = max;
            if (gate.running as f64) < max {
                gate.running += 1;
                return Ok(permit());
            }
            if gate.queue.len() as f64 >= max_queue {
                return Err(Busy);
            }
            let (tx, rx) = oneshot::channel();
            gate.queue.push_back((id, tx));
            (id, rx)
        };
        let mut waiter = Waiter { sem: self, key, id, done: false };
        if matches!(tokio::time::timeout(Duration::from_millis(wait_ms), rx).await, Ok(Ok(()))) {
            waiter.done = true;
            return Ok(permit());
        }
        Err(Busy)
    }

    pub fn stats(&self) -> Vec<Value> {
        let s = self.lock();
        s.gates
            .iter()
            .map(|(key, g)| {
                obj! { "key": key.as_str(), "running": g.running, "queued": g.queue.len(), "maxConcurrency": vr_core::js::n(g.max), "blockedUntil": Value::Null }
            })
            .collect()
    }
}

/// `resolveAccountSemaphoreMaxConcurrency(credentials)`: `None` = no limit.
pub fn limit_of(credentials: &Value) -> Option<f64> {
    match credentials.g("providerSpecificData").opt("maxConcurrency") {
        Some(Value::Null) => None,
        Some(Value::Number(n)) => match n.as_f64() {
            Some(0.0) => None,
            Some(n) if n > 0.0 => Some(n),
            _ => Some(3.0),
        },
        _ => Some(3.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn queues_and_passes_slots_on() {
        let s = Arc::new(Semaphore::default());
        let a = s.acquire("k", 1.0, 2.0, 1000).await.unwrap();
        let (s1, s2) = (s.clone(), s.clone());
        let b = tokio::spawn(async move { s1.acquire("k", 1.0, 2.0, 1000).await.map(|p| p.key.clone()) });
        tokio::time::sleep(Duration::from_millis(10)).await;
        let gone = tokio::spawn(async move { s2.acquire("k", 1.0, 2.0, 1000).await.map(drop) });
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(s.acquire("k", 1.0, 2.0, 1000).await.is_err(), "queue is full");
        gone.abort();
        let _ = gone.await;
        assert!(s.acquire("k", 1.0, 2.0, 20).await.is_err(), "times out");
        drop(a);
        assert!(b.await.unwrap().is_ok());
        assert!(s.stats().is_empty(), "idle gates go away");
    }

    #[tokio::test]
    async fn slot_given_to_a_request_that_left_is_not_lost() {
        let s = Arc::new(Semaphore::default());
        let a = s.acquire("k", 1.0, 5.0, 1000).await.unwrap();
        let mut left = Box::pin(s.acquire("k", 1.0, 5.0, 1000));
        assert!(futures_util::poll!(left.as_mut()).is_pending());
        drop(a);
        drop(left);
        assert!(s.acquire("k", 1.0, 5.0, 10).await.is_ok());
    }
}
