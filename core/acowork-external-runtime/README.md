# acowork-external-runtime

Third-party agent glue runtime ([design 40](../../docs/design/zh/40-external-runtime-protocol.md)).

**Extension rule:** new vendor with an existing transport → add/edit `engines/<id>/` Profile only. New wire protocol → new Transport Driver (rebuild).

## Status

| Piece | Status |
|-------|--------|
| Profile schema (`manifest.toml`) | frozen `schema_version = 1` |
| Transports enum | `acp` / `codex_app_server` / `claude_stream_json` / `pi_rpc` |
| ACP driver | in-process fake + **real stdio spawn** (`serve-fake-acp` for tests) |
| Other drivers | stubs (interface frozen) |
| Bundled profiles | `fake_acp`, `hermes`, `dsh`, `codex`, `claude`, `pi` |
| ARP-min HTTP | `serve` → `/health` `/profiles` `/turn` |
| Node spawn | install dir with `engines/` → sibling `acowork-external-runtime serve …` |

## Commands

```bash
cd core
cargo run -p acowork-external-runtime -- list-profiles
cargo run -p acowork-external-runtime -- validate
cargo run -p acowork-external-runtime -- run-turn --profile fake_acp --message hi
cargo run -p acowork-external-runtime -- serve --listen 127.0.0.1:18090
cargo run -p acowork-external-runtime -- serve-fake-acp   # stdio ACP for driver tests
cargo test -p acowork-external-runtime
```
