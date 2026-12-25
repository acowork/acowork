# dsh-external-bot (sample)

Design 40 external-track skeleton: Node sees `package_kind = "external"` (or the
`engines/` directory) and spawns `acowork-external-runtime serve` instead of
`acowork-runtime`.

Engine Profile lives in [`engines/dsh/`](engines/dsh/) (same schema as the
crate-bundled profile).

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
