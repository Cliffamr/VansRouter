//! Answers in Ollama's format, for `/v1/api/chat`: port of
//! `open-sse/utils/ollamaTransform.js`. It reads event streams only: other
//! answers, errors among them, become an empty message, as in Node.

use crate::reply::Reply;
use vr_core::js::{self, J, JMut, Value};
use vr_core::obj;

/// A tool call whose parts are still coming.
struct Call {
    index: String,
    name: String,
    arguments: String,
}
struct Turn {
    model: Value,
    calls: Vec<Call>,
}
impl Turn {
    fn line(&self, content: Value, calls: Option<Vec<Value>>, done: bool) -> String {
        let mut message = obj! { "role": "assistant", "content": content };
        message.set_opt("tool_calls", calls.map(Value::Array));
        js::stringify(&obj! { "model": self.model.clone(), "message": message, "done": done }) + "\n"
    }
    fn end(&self) -> String {
        self.line("".into(), None, true)
    }
    /// The calls so far, in the order of an object's keys: numbers first.
    fn take_calls(&mut self) -> Vec<Value> {
        let mut calls = std::mem::take(&mut self.calls);
        let number = |c: &Call| c.index.parse::<u32>().ok().filter(|n| n.to_string() == c.index).map_or(u64::MAX, u64::from);
        calls.sort_by_key(number);
        let made = |c: Call| obj! { "function": obj! { "name": c.name, "arguments": js::parse(if c.arguments.is_empty() { "{}" } else { &c.arguments }).unwrap_or_else(|_| js::empty()) } };
        calls.into_iter().map(made).collect()
    }
    /// One event. `None` when it is not as usual, and the rest of it is passed over.
    fn event(&mut self, data: &str, out: &mut String) -> Option<()> {
        let chunk = js::parse(data).ok().filter(|c| !c.is_null())?;
        let choice = chunk.g("choices").at(0);
        let (delta, finish) = (choice.g("delta"), choice.g("finish_reason").s());
        if delta.g("tool_calls").t() {
            for part in delta.g("tool_calls").as_array()? {
                if part.is_null() {
                    return None;
                }
                let index = js::opt_to_string(part.opt("index"));
                let at = self.calls.iter().position(|c| c.index == index).unwrap_or_else(|| {
                    self.calls.push(Call { index, name: String::new(), arguments: String::new() });
                    self.calls.len() - 1
                });
                let (f, call) = (part.g("function"), &mut self.calls[at]);
                for (field, to) in [("name", &mut call.name), ("arguments", &mut call.arguments)] {
                    if f.g(field).t() {
                        to.push_str(&js::to_string(f.g(field)));
                    }
                }
            }
        }
        if delta.g("content").t() {
            out.push_str(&self.line(delta.g("content").clone(), None, false));
        }
        if matches!(finish, "tool_calls" | "stop") {
            let calls = self.take_calls();
            if !calls.is_empty() {
                out.push_str(&self.line("".into(), Some(calls), true));
            } else if finish == "stop" {
                out.push_str(&self.end());
            }
        }
        Some(())
    }
}

/// `transformToOllama(response, model)`
pub fn answer(reply: Reply, model: Value) -> Reply {
    let head = |k: &str, v: &str| (k.to_owned(), v.to_owned());
    let kind = head("content-type", "application/x-ndjson");
    if reply.headers.is_empty() {
        // The client has gone.
        return Reply::full(reply.status, vec![kind], "");
    }
    let mut turn = Turn { model, calls: vec![] };
    let body = reply.body.by_lines(move |lines, last| {
        if last {
            return Ok(turn.end());
        }
        let mut out = String::new();
        for data in lines.split('\n').filter_map(|l| l.strip_prefix("data:")).map(js::trim) {
            if data == "[DONE]" {
                out += &turn.end();
                break;
            }
            turn.event(data, &mut out);
        }
        Ok(out)
    });
    Reply { status: 200, headers: vec![kind, head("access-control-allow-origin", "*")], body }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn tool_calls_arrive_whole() {
        let events = [
            r#"{"choices":[{"delta":{"content":"Halo"}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"function":{"name":"b","arguments":"{\"x\":"}},{"index":0,"function":{"name":"a"}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"function":{"arguments":"1}"}}]},"finish_reason":"tool_calls"}]}"#,
            "[DONE]",
        ];
        let text: String = events.iter().map(|e| format!("data: {e}\n\n")).collect();
        let mut reply = answer(Reply::sse(text, &vec![]), "m".into());
        let lines = String::from_utf8(reply.read().await.unwrap().to_vec()).unwrap();
        let expected = [
            r#"{"model":"m","message":{"role":"assistant","content":"Halo"},"done":false}"#,
            r#"{"model":"m","message":{"role":"assistant","content":"","tool_calls":[{"function":{"name":"a","arguments":{}}},{"function":{"name":"b","arguments":{"x":1}}}]},"done":true}"#,
            r#"{"model":"m","message":{"role":"assistant","content":""},"done":true}"#,
            r#"{"model":"m","message":{"role":"assistant","content":""},"done":true}"#,
        ];
        assert_eq!(lines, expected.map(|l| format!("{l}\n")).concat());
    }
}
