# Rust gateway: porting status

`rust/` is a port of the VansRouter gateway. The Rust server listens on the main
port, answers what has been ported itself and passes every other request to the
Node server unchanged, so all features keep working while the port grows. Both
processes use the same SQLite database.

## Rules

- The JS source is the specification. A Rust function keeps the name of its JS
  counterpart in snake_case and is compared with it on the same input.
- Rust answers a request only when everything it needs is ported (provider,
  combo members, options). When in doubt the whole request goes to Node.
- Provider, model, pricing and capability tables are not copied by hand. They
  are generated: `node rust/scripts/export-data.mjs` after a merge that touches
  them, `--check` to see whether they are up to date.

## Status

| Part | JS | State |
| --- | --- | --- |
| Tables and lookups | `open-sse/providers`, `config`, `services/model.js` | done |
| Translator: OpenAI, Responses, Claude, Gemini, Vertex, Ollama, CommandCode | `open-sse/translator` | done |
| Token savers: RTK, Headroom, Caveman, Ponytail, custom prompts | `open-sse/rtk` | done |
| Chat pipeline, streaming, fallback, combos | `open-sse/handlers`, `services`, `src/sse` | in progress |
| Database, API keys, usage | `src/lib/db` | in progress |
| Server, proxy to Node, live usage, console log | `src/app/api`, `custom-server.js` | in progress |
| Dashboard pages | `src/app` | stays React, served as is |

### Providers that stay on Node

The code of these providers makes the router look like another vendor's own
client or solves captchas for it: Claude (OAuth), Antigravity, ZCode, OpenCode
free, Freebuff, MiMo free, AgentRouter, CodeBuddy. It is not ported; requests
for them always go to the Node server. The list is `NODE_ONLY` in
`scripts/export-data.mjs`.

## Checking a port against the JS

```bash
# record the calls the JS test suite makes (once)
REC_OUT=/tmp/rec npx vitest run --config rust/parity/record.vitest.config.mjs
# run them, plus random variations, through both and compare every byte
cd rust && cargo build --release -p vr-parity && ./parity/check.sh /tmp/rec "" 4
```

`parity/golden.mjs` runs the JS side under a fixed clock and fixed randomness,
`crates/parity` replays the calls in Rust. Known remaining differences come from
impossible input only, such as `messages: "x"`.
