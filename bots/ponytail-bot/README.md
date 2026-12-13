# Ponytail (ACowork edition)

A third-party **MIT** derivative of [Ponytail](https://github.com/DietrichGebert/ponytail),
packaged for the ACowork agent runtime.

> **Provenance.** This is *not* an official upstream release. The upstream author
> never authorised this package and never published it on ACowork. The ACowork
> platform packages and distributes it under its own hub account
> (`github:acowork`); the upstream authorship stays in `manifest.author`.

## Upstream

| | |
|---|---|
| Repository | <https://github.com/DietrichGebert/ponytail> |
| Author | Dietrich Gebert (`DietrichGebert`) |
| License | MIT — the verbatim upstream notice ships in [LICENSE](LICENSE) |
| npm package | `@dietrichgebert/ponytail` |

## What was changed here

- **Prompts** (`prompts/`) — rewritten for the ACowork runtime: tool declarations,
  permission model, memory and skill loading.
- **Skills** (`skills/`) — the upstream skills `ponytail`, `ponytail-audit`,
  `ponytail-debt`, `ponytail-gain`, `ponytail-help`, `ponytail-review` were adapted
  to the ACowork skill format. Upstream's `ponytail-task-to-pr` skill is **not**
  included.
- **Avatar** (`assets/avatar.png`) — an original mascot drawn for this package: a
  panda-head meme figure with a ponytail, black ink line art on white. It borrows
  the *genre* (the panda-head sticker meme), not the upstream artwork — no
  upstream image, logo or mascot is copied or traced.
- **Metadata** — `name`, `role` and `description` were written for this package.
  `agent_id` stays `github.ponytail` so already-installed packages keep upgrading
  instead of forking into a second, differently-named agent.

## Updating from upstream

1. Fetch the upstream tree: `git clone https://github.com/DietrichGebert/ponytail`.
2. Copy the skills you want to adopt into `skills/` and re-adapt them to the
   ACowork skill format. Keep the upstream MIT text and copyright line verbatim.
3. Bump `version` in `manifest.toml` — it is the only version source of truth.
4. Rebuild the package and commit the regenerated artifact in the same change:
   `dev/common/build-agent.ps1 bots/ponytail-bot` (Windows) or
   `dev/common/build-agent.sh bots/ponytail-bot` (POSIX).
5. Re-run the hub mirror (`dev/common/sync-hub-mirror.sh`). The hub copy is
   generated — never hand-edit `bots/<owner>/ponytail/` in the hub repository.

## License

MIT, inherited from the upstream project. The copyright and permission notice
must travel with every copy; [LICENSE](LICENSE) carries it, both in this source
directory and inside the packaged `.bot`.
