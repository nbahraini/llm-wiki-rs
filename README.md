# LLM Wiki — Rust port

A cross-platform desktop application that turns your documents into an
organized, interlinked knowledge base — automatically. A native Rust port of
[nashsu/llm_wiki](https://github.com/nashsu/llm_wiki), which implements
Andrej Karpathy's LLM Wiki pattern: instead of traditional RAG, the LLM
incrementally builds and maintains a persistent wiki from your sources.

**Fully local by default.** Inference runs on your own machine through
llama.cpp with **Qwen3.5-4B (Q4_K_M GGUF)** — currently the strongest model
that runs comfortably on CPU inside **8 GB RAM** (~2.6 GB download,
~3.5–4 GB RAM at 8k context, no GPU needed). Any OpenAI-compatible endpoint
(Ollama, LM Studio, a cloud API) can be used instead.

## What it does

- **Three-layer architecture** (as the original): `raw/sources/` (immutable)
  → `wiki/` (LLM-generated) → `purpose.md` + `schema.md` (direction & rules),
  with `index.md` as the catalog and `log.md` as the operation record.
  The wiki folder is a valid Obsidian vault.
- **Two-step chain-of-thought ingest** — Step 1 analyzes a source (entities,
  concepts, arguments, connections, contradictions), Step 2 generates wiki
  pages with YAML frontmatter, `sources[]` traceability and `[[wikilinks]]`.
- **SHA256 incremental cache** — unchanged sources are never re-ingested.
- **Persistent serial ingest queue** with per-file progress, and a guaranteed
  source-summary page even if the model under-delivers.
- **Knowledge graph** with the original's 4-signal relevance model
  (direct link ×3.0, source overlap ×4.0, Adamic-Adar ×1.5, type affinity ×1.0),
  **Louvain community detection** with cohesion scoring, and **graph insights**
  (surprising cross-cluster connections, knowledge gaps).
- **Search** — keyword retrieval expanded through the relevance graph.
- **Chat** — multi-conversation, persistent, answers grounded in retrieved
  wiki pages with `[[Title]]` citations.
- **Lint** — orphan pages, broken wikilinks, pages without sources.
- **Document support** — txt, md, pdf, csv, json, org.
- **Managed llama-server** — the app can download the model and start/stop
  llama.cpp for you; thinking mode is disabled automatically so small models
  answer directly instead of burning tokens on hidden reasoning.

## New in 1.1 — Telegram & FTP import

**Telegram (your own account).** The Sources tab can connect to Telegram
with your own account and import document files (PDF, txt, md, epub…) into
`raw/sources`, where they are ingested like any other source. It covers:

- every channel and group your account is in (books channels included),
- any **public channel by @name** — resolve it even if you haven't joined,
- your **private channels** (they appear in your chat list once you're a member),
- your **Saved Messages**.

How it works: a small helper binary, `llm-wiki-tg` (MTProto via the Rust
`grammers` library), ships next to the app and holds the session; the GUI
drives it over a local pipe. You need a free **API ID + API Hash** from
<https://my.telegram.org> and your phone number; the login code arrives in
your Telegram app, and two-step verification is supported. The session file
lives in your project's `.llmwiki/telegram.session` — keep it private, it is
equivalent to being logged in. Keep the helper in the same folder as the app.

**Private FTP.** Also in the Sources tab: connect to your own FTP server
(host, port, folder, username, password), list its files, and import +
ingest any of them. Plain FTP in this build (use it on your LAN/VPN);
credentials are stored in the project's local settings file.

## Quick start

1. Run the app. A project is created at `~/llm-wiki` (changeable in Settings).
2. Settings → **Download Qwen3.5-4B** (one time, ~2.6 GB), and put a
   `llama-server` binary next to the app (free from
   [llama.cpp releases](https://github.com/ggml-org/llama.cpp/releases) —
   CPU builds exist for Windows, macOS and Linux), or point the endpoint at
   Ollama/LM Studio.
3. Settings → **Start LLM server**.
4. Sources → **Add source files…** → **Ingest**. Read the result in Wiki,
   explore the Graph, ask questions in Chat.

## Build

```sh
cargo build --release          # Linux / macOS / Windows (MSVC or MinGW)
cargo test                     # unit tests: model, store, graph, search, ingest parsing
./llm-wiki-rs --self-test      # headless smoke test (no LLM needed)
```

CI builds for Windows, macOS (Apple Silicon) and Linux are in
`ci/build.yml` — move it to `.github/workflows/` to enable.

## Differences from the original

The original is a Tauri (TypeScript + Rust) app with a larger feature set.
This port keeps the core pattern and its signature pieces (two-step ingest,
purpose.md, 4-signal graph + Louvain, insights, persistent chat, lint) in a
single native Rust binary with an egui UI, and replaces the cloud-first model
configuration with a local-first one sized for CPU-only 8 GB machines.
Not ported (yet): the Chrome clipper extension, MCP server, deep-research web
search, multimodal image captions, vector embeddings (LanceDB), and the
agent/skills runtime.

## License

MIT for this port's code. The original llm_wiki is under its own license;
Qwen3.5 is Apache-2.0; llama.cpp is MIT.
