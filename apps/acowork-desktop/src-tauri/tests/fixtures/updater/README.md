# Update manifest fixtures

`latest.json` is the real output of `dev/common/release_assets.mjs merge`, and
`artifact.bin.sig` is a real signature from the key whose public half is in
`tauri.conf.json` (`plugins.updater.pubkey`). `artifact.bin` is 32 random bytes
standing in for an installer — this fixture exists to prove the manifest and the
signature chain, never to install anything.

`tests/updater_manifest.rs` consumes them. Regenerate on key rotation:

```bash
npx tauri signer generate -w <key> -p ""        # only when rotating
head -c 32 /dev/urandom > artifact.bin
npx tauri signer sign -f <key> -p "" artifact.bin
# then one latest-fragment-<platform>.json per platform (signature = the .sig
# content) and `node dev/common/release_assets.mjs merge` in that directory
```
