<p align="center">
  <img src="assets/brand-mark.svg" alt="ACowork" width="303">
</p>

<h3 align="center">One platform for humans & AI bots to ship work together</h3>

<p align="center">
  <a href="./LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-blue.svg" alt="License" /></a>
  <a href="https://www.rust-lang.org"><img src="https://img.shields.io/badge/language-Rust-ff6600" alt="Language" /></a>
  <a href="./docs/design/zh/"><img src="https://img.shields.io/badge/docs-design-brightgreen" alt="Docs" /></a>
  <a href="./apps/acowork-desktop/"><img src="https://img.shields.io/badge/status-alpha-orange" alt="Status" /></a>
  <a href="https://discord.gg/4xGRnwvFQV"><img src="https://img.shields.io/badge/discord-join-5865F2?logo=discord&amp;logoColor=white" alt="Discord" /></a>
  <a href="https://deepwiki.com/acowork/acowork"><img src="https://img.shields.io/badge/deepwiki-ask-5B4EE8" alt="DeepWiki" /></a>
</p>

<p align="center">
  <a href="README.zh.md">简体中文</a>
</p>

---

<p align="center">
  <img src="assets/collab-map.svg" alt="ACowork collaboration map: people and bots share one project plan, one workflow and one document, while the bots run on PCs, phones and embedded devices." width="440" />
  <br />
  <em>One workspace, one project plan — people and bots work the same plan, the same workflow, the same document. The bots take the grind; you keep the decisions and the approvals.</em>
</p>

---

<p align="center">
  <img src="assets/desktop-chat.png" alt="The ACowork desktop app: bots and the workspace on the left, a chat with SSE.Rel in the middle, the branch and task panels on the right." width="66%" />
</p>

---

## ✨ Highlights

ACowork is a **multi-user, distributed, AI-native collaboration platform**. People, AI bots, projects, and
documents share one runtime — the same project plan, the same workflow, the same document. The bots take the
grind (the reading, the drafting, the slow repetitive steps); you keep the decisions, the approvals, and the
final say, and work alongside your bots the way you would alongside a human teammate.

| | |
|---|---|
| 👥 **Multi-user, not single-actor** | Real accounts, roles, sessions, per-user audit. Humans and bots share the same chat / project / doc surface — no "AI side panel" silo. |
| 🌐 **Distributed bots, one control plane** | Gateway brokers MQTT + HTTP reverse proxy; Node Services run on every host that hosts Runtimes (GPU box / workstation / cloud VM) — single-host and multi-host share one protocol path. |
| 🗂️ **AI-native project & document management** | `acowork-pm` and `acowork-doc` are first-class services; bots read, write, and collaborate on tasks and documents through REST + MCP — including real-time multi-user editing (Yjs CRDT). |
| 🚀 **One binary, one machine or many** | Start a single host for personal use; enroll `acowork-node` on more machines and the same binary spans your team. No local-vs-remote code branches in Gateway. |
| 🤝 **Same plan, same workflow, same document** | People and bots work one shared set of artefacts. Chat shapes the plan and Execute runs it end-to-end — the chat stage holds no execution tools, so it can only talk, read, and hand off. |
| ⚙️ **Universal protocol** | One contract for runtimes, nodes, and devices. PC, phone, pad, or embedded devices — anything that speaks it joins the network. |
| 🔒 **Process-level isolation** | Every Bot runs as an independent OS process with its own filesystem, memory database, and sandboxed tool execution. |
| 🧠 **Biomimetic memory** | Layered memory on a per-Bot SQLite store — episodic / knowledge / procedural / autobiographical, retrieved by vector + FTS5 hybrid search. |
| 🛡️ **Multi-tier permission system** | Admin/user roles · per-node, per-bot, and per-session visibility with explicit user grants. Least privilege, by default. |
| 🛠️ **Full-stack dev loop** | Desktop App (Tauri v2) supports DevMode: conversational debug, skill hot-reload, step & resume, publishing wizard. |

Every Bot is still an independent **"digital being"**: its own runtime process, private memory, workspace, and
configuration. **Tune prompt, tools, and memory = build a bot.** Personal and sensitive data is
automatically stripped during packaging, so you can share a bot's capabilities freely without leaking your
private memories.

---

## 🏛️ Architecture

Humans drive it from Desktop or Mobile; bots and domain services reach it over the same protocol path. Under the
Gateway sits a flat three-tier chain: **Gateway** → **Node Service** → **Runtime**.

| Tier | Count | Responsibility |
|---|---|---|
| **Clients** · Desktop App · Mobile App | per device | Tauri v2 UI over HTTP + MQTT — same surface, same account |
| **Gateway** · `acowork-gateway` | 1 per cluster | HTTP `:19876`, MQTT `:19875`, reverse proxy, package manager, intent routing, global resources |
| **Node Service** · `acowork-node` | 1 per host | process table, local package store, reverse proxy `:19900`, LSP supervisor |
| **Runtime** · `acowork-runtime` | 1 per `.bot` | loads the package, LLM loop, tool execution, loopback HTTP |

Four co-resident services sit on the same path, exposed to humans and bots alike over REST + MCP:
`acowork-user` (accounts · roles) · `acowork-pm` (projects · tasks) · `acowork-doc` (document library) ·
`acowork-memory` (memory service).

**One machine** — the Gateway auto-spawns the local Node. **Many machines** — enroll `acowork-node` on each host.
One binary, one protocol path, **zero local-vs-remote branches** in the Gateway.

<p align="center">
  <img src="./assets/architecture.svg" alt="ACowork System Architecture" width="100%" />
</p>

> Full topology, protocol paths, and the frozen design boundaries:
> [`docs/design/zh/01-overview.md`](./docs/design/zh/01-overview.md) ·
> [`docs/module-design/zh/`](./docs/module-design/zh/) ·
> [`docs/adr/zh/`](./docs/adr/zh/)

---

## 🚀 Quick Start

Install the Desktop App for your platform — Windows `.msi`, macOS `.dmg`, Linux `.deb` / `.rpm` /
AppImage. The installer bundles the Gateway and every service it supervises.

On first launch, pick a **transport**: **Direct** or **Relay**.

There is no "local vs. remote" switch. The Desktop has exactly one connection setting — the
Gateway server address. Whether that address is on this machine is *derived*, not chosen
(ADR-115); `localhost` is simply the first entry in the address list.

### 1. Direct

Talk to a Gateway over its address.

- **Step 1** — launch the Desktop App.
- **Step 2** — in **Settings → Gateway → Gateway Connection**, keep the **Direct** transport
  and pick an address from the list (or type one).

Two common cases, same setting:

- **This machine** — `http://127.0.0.1:19876`. If no Gateway is listening there, the app
  starts one for you. The Gateway auto-spawns one local Node Service, so a single machine is a
  complete deployment.
- **Another machine** — start a Gateway there:

  ```bash
  acowork-gateway --daemon
  ```

  then enter `http://<gateway-host>:19876`. Bind it wide for LAN access with
  `--addr 0.0.0.0:19876 --mqtt-addr 0.0.0.0:19875 --advertise-host <gateway-host>`.

### 2. Relay

Reach a Gateway through the cloud relay — for a NAT'd host, or a home Gateway you want on
the go.

- **Step 1** — on the Gateway machine, enable the tunnel in `gateway.toml`
(`~/.acowork/acowork-gateway/config/`) and restart the Gateway:

```toml
[relay]
enabled = true
url = "wss://<relay-domain>/tunnel"
```

- **Step 2** — launch the Desktop App.
- **Step 3** — in **Settings → Gateway → Gateway Connection**, choose **Relay** and enter
  `https://<gw-id>.<relay-domain>`. The `<gw-id>` is shown in the Desktop App's Gateway
  settings.

The relay address is always `https://` — it carries the WSS MQTT bridge. Operators can also
flip the tunnel at runtime with `POST /api/relay/enable`, which needs a signed-in account
token.

Bots are created through the **Create Bot wizard** in the app.

---

## 🔨 Building from Source

Development build — native window with a hot-reloading frontend:

```bash
cd apps/acowork-desktop
npm install
npm run core:build:debug      # build the core binaries the app shells out to
npm run tauri dev             # native window, HMR frontend
```

Release installers (`.msi` / `.dmg` / `.deb` / `.rpm` / AppImage):

```bash
cd apps/acowork-desktop
npm run tauri build           # beforeBuildCommand auto-runs core:build:release + npm build + tauri bundle
```

Full build, packaging, CI, and deployment guide: [`dev/README.md`](./dev/README.md) · [`AGENTS.md`](./AGENTS.md)

---

## 📚 Documentation

- Architecture design: [`docs/design/zh/`](./docs/design/zh/)
- AI-generated code wiki (DeepWiki): [deepwiki.com/acowork/acowork](https://deepwiki.com/acowork/acowork)
- Module-level design: [`docs/module-design/zh/`](./docs/module-design/zh/)
- Design notes & decision history: [`docs/adr/zh/`](./docs/adr/zh/)
- Developer conventions: [`AGENTS.md`](./AGENTS.md)

---

## 🗂️ Related Repositories

ACowork is not one repository. The platform itself lives here; everything that
extends it lives in its own repo, each with its own release cadence.

| Repository | What it holds | Development status |
|---|---|---|
| [**ACowork**](https://github.com/acowork/acowork) *(this repo)* | The platform: Rust workspace (`core/`) with Gateway · Node · Runtime and the user / pm / doc / memory services, the Tauri desktop & mobile apps, the first-party bot sources in `bots/`, and the design docs under `docs/` | **Active, alpha.** Version `0.1.1`; `dev/ci.sh` is the contract, releases ship as Tauri bundles from a `v*` tag |
| [**ACoworkBotHub**](https://github.com/acowork/ACoworkBotHub) | Community bot registry behind [hub.acowork.ai](https://hub.acowork.ai): one directory per bot under `bots/<owner>/<name>`, plus the trust anchors in `registry/`. CI builds, signs and publishes the `.bot` packages and `index.json` — no binaries are committed. `bots/official/**` is a generated mirror of this repo's `bots/` | **Live.** Published on merge to `main`; official bots stay upgradeable because their ids and source of truth remain in the main repo |
| [**ACoworkAppGallery**](https://github.com/acowork/ACoworkAppGallery) | Hosted-app registry behind [gallery.acowork.ai](https://gallery.acowork.ai): registration only (`gallery.json` + README + icon per app), pointing at external repos and their Release assets with a `sha256`. The Desktop Apps panel reads `https://gallery.acowork.ai/data/index.json` | **Live.** Six official listings published; an entry stays catalog-only until its Release asset lands, since the Gateway refuses an empty digest |
| [**ACoworkRuntimeAndroid**](https://github.com/acowork/ACoworkRuntimeAndroid) | Android / Termux ports of `acowork-runtime` and `acowork-node`: the platform-neutral `acowork-platform-contract` layer, the `acowork-android` host layer, the `acowork-android` CLI and an APK build | **Early development.** 636 tests pass and the chain has run on a physical device; the CLI ships (`probe` / `exec` / `settings` / `evidence` / `serve` / `runtime`), the APK deliverable is still open. Not production-hardened, docs are Chinese-only |
| [**deepseek-harness-runtime**](https://github.com/acowork/deepseek-harness-runtime) | ACowork's mirror of [DeepSeek Harness](https://github.com/deepseek-ai/deepseek-harness) (`dsh`), the everything-is-a-plugin agent harness built on Cordis — the reference third-party engine for the pluggable-runtime protocol | **Mirror in sync, integration not started.** Tracks upstream `dsh 0.2.3-alpha.2` (developer preview, breaking changes expected); no ACowork-specific commits landed yet |

---

## 🧪 References & Acknowledgments

ACowork's design draws inspiration from:

- [ZeroClaw 🦀](https://github.com/zeroclaw-labs/zeroclaw) — trait-driven runtime, security decorators, streaming parser
- [Grafeo](https://github.com/GrafeoDB/grafeo) — hybrid (vector + lexical) retrieval over a local store; the storage engine has since moved to SQLite (ADR-082)
- [Mem0](https://github.com/mem0ai/mem0) — multi-level memory, user/session/Agent state
- [HippoRAG](https://github.com/OSU-NLP-Group/HippoRAG) — neurobiology-inspired long-term memory, associative diffusion
- [LightMem](https://github.com/zjunlp/LightMem) — lightweight memory compression
- [OpenCode](https://github.com/anomalyco/opencode) — multi-agent collaboration, provider-agnostic design

---

## 🤝 Contributing

The project is in **active implementation (Alpha)**. Code, design feedback, and reviews are all welcome:

- Open issues for bug reports, proposals, or design feedback
- Read [`AGENTS.md`](./AGENTS.md) for project conventions before opening a PR
- Read [`CONTRIBUTING.md`](./CONTRIBUTING.md) for the build, test, and review gates
- Report security issues privately, per [`SECURITY.md`](./SECURITY.md)
- Participation is governed by the [`CODE_OF_CONDUCT.md`](./CODE_OF_CONDUCT.md)

---

## 📄 License

Apache-2.0 — see [`LICENSE`](./LICENSE) for details.

The code is open source. The **ACowork** name, wordmark and logo are trademarks
of TRANXON and are not covered by that license — see the TRADEMARKS section at
the end of [`LICENSE`](./LICENSE).

---

<p align="center">
  <b>ACowork — AI Bots Collaboration Platform</b><br>
  <i>An all-in-one platform for humans and AI bots.</i>
</p>


