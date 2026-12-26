# dsh-external-bot (role sample)

Design 40 + runtime-binding sample: the package is a **role** (`com.acowork.sample.harness`),
not an engine id. `package_kind = "external"` and `engines/dsh/` only set the
**default** [`RuntimeBinding`](../../docs/plan/zh/runtime-binding.md). After
install, Desktop **Setup → Runtime** can cold-switch the instance to builtin
or another external profile (Codex / Claude / Pi / …).

Node spawn uses `{work_dir}/config/runtime_binding.json` when present; otherwise
the package default.

Engine Profile lives in [`engines/dsh/`](engines/dsh/) (same schema as the
crate-bundled profile). Platform catalog still owns `acowork-external-runtime/engines/*`.

## Local CLI smoke (no Desktop install needed for this step)

```powershell
cd E:\projects\tranxon\ACoworkDev\core
$env:DEEPSEEK_API_KEY = [Environment]::GetEnvironmentVariable("DEEPSEEK_API_KEY","User")
cargo run -p acowork-external-runtime -- --engines-dir ..\bots\dsh-external-bot\engines detect --profile dsh
cargo run -p acowork-external-runtime -- --engines-dir ..\bots\dsh-external-bot\engines run-turn --profile dsh --message "Reply with exactly: pong"
```

## Notes

- Desktop Models key does **not** feed `dsh --profile acp`; use User env `DEEPSEEK_API_KEY` for CLI/Node-spawned turns until a shared credentials path exists.
- This tree is a source sample; packaging into `.bot` / hub mirror is follow-up.
- Legacy installs with `com.acowork.external.dsh` keep working; new installs use `com.acowork.sample.harness`.
