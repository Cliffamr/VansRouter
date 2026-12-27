# Rust gateway: porting status

`rust/` is a port of the VansRouter gateway. The Rust server listens on the main
port, answers what has been ported itself and passes every other request to the
Node server unchanged, so all features keep working while the port grows. Both
processes use the same SQLite database. Node only runs while something needs it.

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
| Chat pipeline, streaming, fallback, combos | `open-sse/handlers`, `services`, `src/sse` | done |
| Amazon Bedrock (keys, AWS profiles, signed requests, binary streams), Google Vertex (keys, service accounts, `gcloud` logins, Veo) | `open-sse/executors`, `shared`, `utils/aws*`, `handlers/videoProviders` | done |
| OpenCode Go, OpenCode Zen with a key, Kimchi, Devin's program (`devin acp`) | `open-sse/executors` | done |
| Codex (chat with a ChatGPT account) | `open-sse/executors/codex.js` | done, but Node serves it unless told otherwise, see below |
| Database, API keys, usage | `src/lib/db` | done |
| `/v1/chat/completions`, `/v1/messages`, `/v1/responses` (and `/compact`), `/codex/*`, `/v1/models` | `src/app/api/v1` | done |
| `/v1beta/models` (Google's format), `/v1/api/chat` (Ollama's), `/v1/messages/count_tokens`, `/v1/models/info`, `OPTIONS` | `src/app/api/v1`, `v1beta` | done |
| `/v1/embeddings`, `/v1/systemone`, `/v1/images/generations`, `/v1/audio/speech`, `/v1/audio/transcriptions`, `/v1/search`, `/v1/web/fetch`, `/v1/videos/*` | `src/sse/handlers`, `open-sse/handlers` | done |
| Server, proxy to Node, live usage, console log, circuit breakers | `src/app/api`, `custom-server.js` | done |
| `/v1/audio/voices` and the voice lists of the dashboard | `src/app/api/v1`, `src/app/api/media-providers` | done, without those of Edge and Google |
| Dashboard API, what only needs the database: keys, models, combos, settings, backups, usage, prices, proxies, the user's own servers, accounts | `src/app/api` | done |
| Signing in with a password or with OpenID Connect, the wait after failed attempts, changing the password | `src/app/api/auth`, `src/lib/auth` | done |
| Renewing the tokens of accounts somebody signed in to, before they end and after a refusal | `src/sse/services/tokenRefresh.js`, `open-sse/services` | done for the providers served here |
| Signing in to accounts: xAI, GitLab, Cline, Kimchi, Kimi, Kilo Code, Nous, Muse, and pasted tokens of GitLab and Zed | `src/app/api/oauth`, `src/lib/oauth` | done |
| Trying out accounts, keys and models, circuit breakers, model lists of providers | `src/app/api/providers`, `src/app/api/models` | done for the providers served here |
| Relays put on Vercel, Cloudflare, Deno and Netlify, free proxies, public tables | `src/app/api/proxy-pools`, `src/app/api/pricing`, … | done |
| Quotas of accounts, resetting Codex limits | `src/app/api/usage`, `open-sse/services/usage` | done for the providers served here |
| The translator page | `src/app/api/translator` | done |
| Settings of command line tools (24 of them) | `src/app/api/cli-tools` | done, without the interception for Antigravity |
| Headroom: status, start, stop, extras, its own pages; MCP | `src/app/api/headroom`, `src/app/api/mcp` | done, on Windows start and stop are on Node |
| Who may come in, and the refusals | `src/dashboardGuard.js` | done |
| The daily look at models.dev, tidying up accounts, new quotas of Kimchi | `src/lib/modelCatalog`, `src/instrumentation.js`, `src/shared/services/initializeApp.js` | done |
| Dashboard API, the rest: tunnels, pxpipe, updates and shutdown, interception (MITM) | `src/app/api` | on Node; the state of tunnels and pxpipe is answered here while they are off |
| Dashboard pages and their files | `src/app` | still React, built once by Next and served by the gateway |

## How it runs

```bash
npm run build:gateway   # needs Rust 1.89 or later and a C compiler
npm run build
npm start               # as before
```

Every way to start VansRouter (npm, PM2, Bun, Docker) runs `custom-server.js`.
When the gateway has been built, that file hands over to it: the gateway takes
the process and the main port and starts the same file again behind it, on a free
loopback port. Without the program, or with `VANSROUTER_GATEWAY=0`, Node answers
alone as it always did. The Docker image contains the gateway; the npm package
`vansrouter` (`cli/`) does not, it is one package for every platform.

Node keeps making and migrating the database. When there is one of the schema
version the gateway knows, and it is whole, the gateway answers at once and Node
is not started. Otherwise Node starts first and gets everything until then.
What the gateway changes there Node sees at once, except what it remembers for a
while: prices (5 s), names of accounts and models allowed to a key (30 s).

| Variable | Meaning |
| --- | --- |
| `VANSROUTER_GATEWAY` | `0`: Node alone; a path: this program. Else `vansrouter` beside `custom-server.js`, then `rust/target/release/vansrouter` |
| `PORT`, `--port`, `HOSTNAME` | as for Node |
| `VANSROUTER_NODE_SERVER`, `VANSROUTER_NODE`, `VANSROUTER_NODE_ARGS` | what the gateway starts behind it; set by `custom-server.js`. Without them: the `custom-server.js` next to the program or in the current folder, with `node` |
| `VANSROUTER_NODE_PROVIDERS` | providers left to Node, names with commas between them; `codex` when it is not set, empty for none |
| `VANSROUTER_NODE_IDLE` | minutes without a request after which Node ends, 15 when it is not set; `0`: Node always runs |
| `VANSROUTER_ENV_FILES` | what the `.env` files say, as JSON; set by `custom-server.js`. Without it the gateway starts Node first, to learn it from there |

### Node, when it is needed

Node starts with the first request that has to go there, which waits for it (about
a second on a fast machine) and for the work of a start (`/api/init`: the saved
outbound proxy, tunnels), and ends after a quarter of an hour without one. It
runs all the time while a setting gives it work that no request shows: a tunnel,
Tailscale, the interception, pxpipe, or pings that start a quota
(`Server::needs_node`). The dashboard does not wake it, apart from the page of the
interception, whose state only Node knows. What both know a part of, such as the
requests under way, is put together while Node runs; asking for it neither starts
Node nor keeps it running. `LOG_LEVEL=DEBUG` names every request that goes there.

The gateway sets `VANSROUTER_FRONT_TOKEN` and `VANSROUTER_SHARED_DB=1` for its
Node process. The token lets Node trust the client address the gateway reports,
and marks the line in which Node tells the gateway what the `.env` files hold;
the other makes Node take the write lock at the start of a transaction, which two
processes on one database need. Without them nothing changes in Node.

- What both print goes to one log. A terminal or pipe that nobody reads holds up
  neither of them.
- If Node crashes it is started again, not before 1 s (up to 30 s if it keeps
  crashing); chats go on meanwhile, also when it does not start at all. If it
  ends with code 0 (shutdown or update from the dashboard), the gateway ends too.
- SIGTERM or SIGINT ends Node first, then writes what is left and ends.
- What the gateway writes and Node keeps in its memory too, it tells Node:
  `POST /api/gateway/changed`, with the token of the command line tools. Node then
  applies the outbound proxy, starts rotations anew and forgets its model list.

### The dashboard's pages

They stay React. `npm run build` makes each of them once, as a file, and the
gateway sends that file (`crates/gateway/src/pages.rs`), with the headers, the
redirects and the access rules Next and `dashboardGuard.js` apply. No page may
therefore read the database or cookies while it is made; what it shows it asks
the API for. `tests/unit/dashboard-built-pages.test.js` watches over that.

Pages with a name that only the user's database knows, such as
`/dashboard/providers/openai-compatible-chat-1b2c…`, are built once with
`__any__` in place of the name, by `generateStaticParams` in the layouts beside
them; the gateway puts the real name there. Names with other characters than
`a-z`, `0-9` and `-` go to Node, as do the few addresses that belong to Next
itself (`/_next/image`, `/_next/data`), requests for a part of a file, and
everything when there is no build beside `custom-server.js`.

### What goes to Node

- providers that stay on Node (below), and those whose own protocol is not
  ported: `IN_NODE` in `crates/gateway/src/executor.rs`;
- Codex, unless `VANSROUTER_NODE_PROVIDERS` is set without it. Here its requests
  go out under the name of this program and with other first instructions than in
  Node, and nobody has tried yet whether the backend of ChatGPT takes them. Its
  pictures, transcriptions and quotas stay on Node either way;
- the free models of OpenCode Zen, and its accounts without a key or with a proxy
  pool; Devin's program when it has a proxy;
- Gemini accounts with a refresh token: renewing it takes a secret of Google's
  own program, which is not repeated here;
- Bedrock accounts that name an AWS profile, when the environment or the usual
  profile asks for other addresses of Amazon's servers (`AWS_ENDPOINT_URL*`,
  `endpoint_url`, `services`, FIPS, dual stack);
- Google service accounts whose key is not an RSA key of 2048 to 4096 bits in
  PKCS#8 with a usual exponent (`can_sign_in` in the same file);
- combo members of such providers, one by one; whole combos when they are
  "smart", nested more than six deep, or have no member served here;
- everything when no native SQLite driver works and Node falls back to `sql.js`,
  which keeps the database in its memory;
- everything while request logging to files or pxpipe is on;
- requests from elsewhere to an address written in an unusual way (`//`, `..`),
  and those with an odd token that was made with our own secret and has not ended;
- `/responses` and `/systemone` without `/v1`, which no access check covers, and
  `HEAD`;
- bodies that make the JS code stumble (`null`, a number for a list), because its
  error texts name variables of the minified build;
- recordings and videos of more than 100 MB or of unknown size;
- of the dashboard's calls: tests, model lists, quotas and sign-ins of the
  providers that stay on Node, and of GLM, which goes by the name of ZCode;
  tunnels, interception and pxpipe while they are on, updates, the keyring in which Zed
  keeps its login; settings files of command line tools that are broken, hold
  something unusual or cannot be written.
  `route` in `crates/gateway/src/api/mod.rs` names the ones answered here;
  anything unusual in one of them goes to Node as it came.

Three of these are left there for a reason. Tunnels and Tailscale open this
machine to the internet, the latter with an administrator's rights, and could not
be tried out where this port was made. pxpipe is a JavaScript library that runs
inside Node. An update replaces the npm package, which holds no gateway.

Besides chat, these stay there as well: speech with `edge-tts`, `google-tts`
(unofficial addresses, asked as a browser would) and `local-device`; speech with
Polly and self-hosted servers, which Node only refuses; transcription through
Codex and Gemini Live; images through Codex and Antigravity; search through
Antigravity; embeddings through GitHub. Each file in
`crates/gateway/src/kinds/` says so in its `is_in_node`.

### Providers that stay on Node

The code of these providers makes the router look like another vendor's own
client or solves captchas for it: Claude (OAuth), Antigravity, ZCode, OpenCode
free, Freebuff, MiMo free, AgentRouter, CodeBuddy. It is not ported; requests
for them always go to the Node server. The list is `NODE_ONLY` in
`scripts/export-data.mjs`.

The same goes for GitHub Copilot, Kiro, Cursor, Qoder, Qwen, iFlow, Gemini CLI,
Grok CLI, CommandCode, MiniMax Code and the web pages of Grok, Perplexity and
Muse Spark, which are in `IN_NODE`.

## Differences on purpose

Towards clients:

- An event stream that answers a non-streamed request and is cut in the middle
  becomes a 502 and the next account is tried. In Node the route crashes: an
  empty 500, or "Invalid JSON body" for Responses clients.
- The same goes for a web page (`/v1/web/fetch` with Jina) that is cut: Node's
  route crashes, the gateway answers 502.
- When a stream ends before its start, or its client leaves, the "running"
  counter goes down at once. Node leaves that to a timer of a minute.
- An offer to switch to HTTP/2 without TLS is answered over HTTP/1.1.
- `/v1/audio/voices` works when the dashboard asks for a login; Node asks its own
  dashboard API without one.
- An account whose test renews its token keeps the new one even if the account
  then does not work; Node throws it away. With Cline, Node also renews a second
  time with the old token and answers 500 when a connection breaks.
- The model test of the user's own servers works when a login is required; Node
  asks its own route without one and finds "No models configured".
- Names of language variants are shown as their code.
- The translator page shows the request the gateway itself would send. Bedrock,
  Vertex, Devin and the providers of Node are shown by Node.
- Kilo's settings in VS Code are left alone when they cannot be understood
  (comments); Node writes over them. The key database of Oh My Pi is always
  written; Node needs `better-sqlite3` for it. `devin --version` gets 30 s.
- Headroom is not sent `x-9r-*`, among them a secret of Node, nor `x-forwarded-*`.
  Looking for Python and pip does not hold up other requests.
- What changes something is finished when the client leaves.
- A part of a page that is loaded ahead for a name that does not exist comes with
  the status 200 at once. Node says 404 the first time and 200 from then on.
- Dashboard answers that hold data of both processes (live usage, console log,
  circuit breakers) are not compressed.
- Input that no client sends, such as `messages: "x"`, can give another error
  text.

- The gateway counts failed logins by itself; the count of Node does not matter
  behind it.
- A backup needs the password again unless the call carries the right token of
  the command line tools. Node is content with any text in that header.
- An OpenID token that names another visit (`nonce`) is refused. Node does not
  look at it. Signatures with ES512 and ML-DSA are not known here.

Towards providers:

- When a renewed token is refused because the Node process was faster with it,
  the gateway takes the one Node stored. Requests that need a new token after a
  refusal at the same time share one.
- The page where one signs in to xAI is told that `vansrouter` sends the visitor;
  Node says `cli-proxy-api`.
- Roles and sign-ins of an AWS profile are asked for through the same proxies as
  everything else; Amazon's library for Node knows no proxy. The files under
  `~/.aws` are read again whenever new keys are needed, not once per process, a
  role's session is called `vansrouter-<time>` unless the profile names it, and a
  `credential_process` sees the environment of the gateway, without what only the
  `.env` files hold.
- Speech recordings for the test of a model arrive as a form; Node sends the text
  `[object FormData]`, and probably does so for relays on Cloudflare too.
- The question for the newest version goes through the proxy of the environment.
- A renewal for Cline, ClinePass or Kimi is shared for 10 s by all that hold the
  same token.
- Text that begins with `-` gets a space before it is given to `say`.
- The gateway introduces itself as `VansRouter/<version>` where Node sent `node`,
  and leaves out `accept-language`, `sec-fetch-mode`, `pragma` and
  `cache-control`, which Node's `fetch` adds. Zed gets `content-type` once.
- OpenCode, Kimchi and Codex get the name of this program too; Node sends the
  names of their own. OpenCode Zen is not sent the tools that Node makes up, and
  tools keep their names. What a client that is one of these programs says about
  itself is passed on. Codex is told that it is a helpful assistant when the
  client gives no instructions, not that it is Codex.
- `/v1/responses/compact` asks Codex at the address for it. Node takes the
  address the request before should have had.
- Devin's program is not sent a signal at the end: its input ends, and it is
  stopped when it has not left two seconds later.
- Each try of a request starts from what the client sent. In the JS version
  changes made for one account could show up in the next try.
- A 401 or 403 from an API key is not followed by three seconds of attempts to
  refresh a token that does not exist.
- When the outbound proxy setting is switched off, the gateway goes back to the
  proxy variables of its own environment.
- The model list of an Anthropic-compatible provider whose base URL ends in
  `/messages` is asked for at the right address.
- Requests to an address the user or a client gave (model lists of compatible
  providers, `provider_options.baseUrl` of a search) may not lead into the user's
  own network. The gateway checks this again for every redirect; Node's
  `guardedFetch` follows a redirect wherever it leads, and never ends when the
  answer has more than about 64 KB.
- Cloudflare gets a real form for its Flux 2 image models. Node sends the text
  `[object FormData]`: the `FormData` of Next is unknown to its `fetch`.

In the log:

- A combo member served by Node, or unknown, prints its own `📥` line.
- Messages of several lines are kept as separate lines.
- All certificates nobody vouches for are reported under one name.
- Lines of the development log (`dbg`) are not printed.

## Checking a port against the JS

Three programs run both versions and compare everything they can see. The first
two need only the source, the third a production build (`npm run build`).

```bash
cd rust && cargo build --release

# 1. functions: record the calls the JS tests make (once), then replay them and
#    random variations of them
REC_OUT=/tmp/rec npx vitest run --config rust/parity/record.vitest.config.mjs   # from the repository root
./parity/check.sh /tmp/rec "" 4

# 2. database: the same random operations on two copies
./parity/scenario.sh 800 1 2 3

# 3. whole requests: about 8,600 against a made-up provider, first to Node, then to
#    the gateway; compares answers, provider calls, accounts, usage, records, log
./parity/e2e.sh ../.next/standalone "" 24
#    or some of them, with another program than the release build
GATEWAY=target/debug/vansrouter ./parity/e2e.sh ../.next/standalone '^search/' 12
#    the same with a Node that sleeps after every request
VANSROUTER_NODE_IDLE=0.01 ./parity/e2e.sh ../.next/standalone '^dashboard/' 12
#    texts of JSON errors, which end up in some answers
node parity/json.mjs > /tmp/json.jsonl && target/release/replay /tmp/json.jsonl
#    starting, stopping, crashes, clients that leave, a Node that sleeps
node parity/e2e/life.mjs --node ../.next/standalone --gateway target/release/vansrouter --work /tmp/life
#    what somebody sees in a browser on every page (needs Playwright)
node parity/e2e/browser.mjs --node ../.next/standalone --work /tmp/seen/node
node parity/e2e/browser.mjs --node ../.next/standalone --gateway target/release/vansrouter --work /tmp/seen/rust --port 23960
node parity/e2e/browser.mjs --compare /tmp/seen/node/seen.json /tmp/seen/rust/seen.json
```

`parity/golden.mjs` runs the JS side under a fixed clock and fixed randomness,
`crates/parity` replays the calls in Rust. Known remaining differences come from
impossible input only. `parity/e2e/compare.mjs` lists the differences of an
earlier run and holds the ones that are expected, with their reasons. The runs
have no network, so nothing reaches a real provider.
`E2E_LOG=DEBUG` compares the detailed log as well; `FULL=1` adds the slow
combinations of provider error and format that differ only in their waiting;
`KEEP=1` keeps equal results too.
