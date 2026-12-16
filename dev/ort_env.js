// ort_env.js — Smart ONNX Runtime auto-detection and environment setup
//
// Used by tauri.conf.json's beforeDevCommand so that `npm run tauri dev` works
// without any manual env-var setup on any platform.
//
// Platform default EP features (Cargo):
//   Windows     → directml (+cuda if toolkit present)
//   Linux       → cuda      (runtime soft-fails to CPU if no driver)
//   macOS arm64 → coreml
//   macOS Intel → CPU only
//
// Local `.ort/` is used only when the DLL/dylib/so actually contains the
// platform EP (DirectML / CUDA / CoreML). A CPU-only Microsoft zip is ignored
// so we fall through to `download-ort,<ep>` and fetch a matching pyke package.
//
// Usage: node dev/ort_env.js <command...>

const { spawn } = require("child_process");
const fs = require("fs");
const path = require("path");
const os = require("os");

const workspaceRoot = path.resolve(__dirname, "..");
const ortBase = path.join(workspaceRoot, ".ort");

const isWin = process.platform === "win32";
const isMac = process.platform === "darwin";
const arch = process.arch;            // 'arm64' | 'x64'
const isAppleSilicon = isMac && arch === "arm64";
const isLinux = process.platform === "linux";

const libName = isWin
    ? "onnxruntime.dll"
    : isMac
        ? "libonnxruntime.dylib"
        : "libonnxruntime.so";

/**
 * ASCII marker that must appear inside an EP-capable ORT binary.
 * Prefer AppendExecutionProvider_* — NuGet/pyke EP builds export these;
 * the canonical "XxxExecutionProvider" string is not always present as text.
 */
function requiredEpMarker() {
    if (isAppleSilicon) return "CoreMLExecutionProvider";
    if (isWin) return "AppendExecutionProvider_DML";
    if (isLinux) return "CUDAExecutionProvider";
    return null; // Intel Mac — CPU-only ORT is fine
}

function dllHasMarker(filePath, marker) {
    if (!marker) return true;
    try {
        const buf = fs.readFileSync(filePath);
        return buf.includes(Buffer.from(marker, "ascii"));
    } catch (_) {
        return false;
    }
}

function isUsableOrtLib(dylibPath) {
    if (!fs.existsSync(dylibPath)) return false;
    return dllHasMarker(dylibPath, requiredEpMarker());
}

/**
 * Try to find a usable libonnxruntime file that matches the platform EP.
 * Returns { libDir, dylib, source } or null.
 */
function findOrt() {
    const marker = requiredEpMarker();

    // ── Source 1: .ort/ directory (prefer EP-named installs) ─────────────
    try {
        const entries = fs.readdirSync(ortBase, { withFileTypes: true });
        const dirs = entries
            .filter((e) => e.isDirectory() && e.name.startsWith("onnxruntime-"))
            .map((e) => e.name)
            .sort((a, b) => {
                // Prefer names that advertise the EP we need.
                const score = (n) => {
                    if (isWin && n.includes("directml")) return 0;
                    if (isAppleSilicon && n.includes("coreml")) return 0;
                    if (isLinux && n.includes("cuda")) return 0;
                    return 1;
                };
                return score(a) - score(b) || b.localeCompare(a);
            });
        for (const name of dirs) {
            const libDir = path.join(ortBase, name, "lib");
            const dylib = path.join(libDir, libName);
            if (isUsableOrtLib(dylib)) {
                return { libDir, dylib, source: name };
            }
            if (fs.existsSync(dylib) && marker) {
                console.log(`[ort_env]   skip ${name}: missing ${marker}`);
            }
        }
    } catch (_) {
        // .ort/ not found or unreadable
    }

    // ── Source 2: Cargo registry cache (from `download-ort` feature) ────
    const cargoCache = path.join(os.homedir(), ".cargo", "registry", "cache");
    if (fs.existsSync(cargoCache)) {
        try {
            for (const cacheEntry of fs.readdirSync(cargoCache)) {
                const full = path.join(cargoCache, cacheEntry);
                if (!fs.statSync(full).isDirectory()) continue;
                try {
                    for (const sub of fs.readdirSync(full)) {
                        if (!sub.startsWith("onnxruntime-")) continue;
                        const libDir = path.join(full, sub, "lib");
                        const dylib = path.join(libDir, libName);
                        if (isUsableOrtLib(dylib)) {
                            return { libDir, dylib, source: `cargo-cache:${cacheEntry}/${sub}` };
                        }
                    }
                } catch (_) {}
            }
        } catch (_) {}
    }

    // ── Source 3: Cargo registry src (unpacked) ─────────────────────────
    const cargoSrc = path.join(os.homedir(), ".cargo", "registry", "src");
    if (fs.existsSync(cargoSrc)) {
        try {
            for (const cacheEntry of fs.readdirSync(cargoSrc)) {
                const full = path.join(cargoSrc, cacheEntry);
                if (!fs.statSync(full).isDirectory()) continue;
                try {
                    for (const sub of fs.readdirSync(full)) {
                        if (!sub.startsWith("onnxruntime-")) continue;
                        const libDir = path.join(full, sub, "lib");
                        const dylib = path.join(libDir, libName);
                        if (isUsableOrtLib(dylib)) {
                            return { libDir, dylib, source: `cargo-src:${cacheEntry}/${sub}` };
                        }
                    }
                } catch (_) {}
            }
        } catch (_) {}
    }

    return null;
}

/**
 * True when a CUDA toolkit is present on this machine (nvcc or CUDA_PATH).
 * Used on Windows to optionally stack CUDA on top of DirectML.
 */
function hasCudaToolkit() {
    if (process.env.CUDA_PATH || process.env.CUDA_HOME || process.env.ACOWORK_EMBED_CUDA === "1") {
        return true;
    }
    try {
        const { execSync } = require("child_process");
        execSync("nvcc --version", { stdio: "ignore" });
        return true;
    } catch (_) {
        return false;
    }
}

/**
 * Platform EP features only (no download-ort). Used when a matching local ORT
 * already exists via ORT_LIB_LOCATION.
 */
function pickEpFeatures() {
    const parts = [];
    if (isAppleSilicon) {
        parts.push("coreml");
    } else if (isWin) {
        parts.push("directml");
        if (hasCudaToolkit()) parts.push("cuda");
    } else if (isLinux) {
        // Default CUDA on Linux; runtime soft-fails to CPU if the driver is absent.
        parts.push("cuda");
    }
    return parts.join(",");
}

/**
 * Features when no usable local ORT — always include download-ort so cargo
 * fetches a pyke package that contains the platform EP.
 */
function pickEmbedFeatures() {
    const ep = pickEpFeatures();
    return ep ? `download-ort,${ep}` : "download-ort";
}

const ort = findOrt();
const env = { ...process.env };

if (ort) {
    env.ORT_LIB_LOCATION = ort.libDir;
    env.ORT_DYLIB_PATH = ort.dylib;
    env.ORT_PREFER_DYNAMIC_LINK = "1";
    console.log(`[ort_env] ✓ ONNX Runtime found: ${ort.source}`);
    console.log(`[ort_env]   ORT_LIB_LOCATION=${ort.libDir}`);
} else {
    console.log(`[ort_env] ⚠ No EP-capable ONNX Runtime in .ort/ or cargo cache`);
    console.log(`[ort_env]   Will inject ${pickEmbedFeatures()} for acowork-embed builds`);
}

let args = process.argv.slice(2);
if (args.length === 0) {
    console.error("Usage: node dev/ort_env.js <command...>");
    process.exit(1);
}

// ── Auto-inject --features for acowork-embed ───────────────────────────────
{
    const isCargoBuild = args[0] === "cargo" && (args[1] === "build" || args[1] === "check" || args[1] === "test");

    function targetsEmbedCrate(argv) {
        for (let i = 0; i < argv.length; i++) {
            if (argv[i] === "-p" || argv[i] === "--package") {
                if (argv[i + 1] === "acowork-embed") return true;
            }
        }
        return false;
    }
    const targetsEmbed = targetsEmbedCrate(args);

    if (isCargoBuild && targetsEmbed) {
        const wanted = ort ? pickEpFeatures() : pickEmbedFeatures();
        if (!wanted) {
            console.log(`[ort_env] → no EP features for this platform, skipping injection`);
        } else {
            const SHELL_OPS = new Set(["&&", "||", ";", "|", ">", ">>", "<"]);
            let insertAt = args.length;
            for (let i = 1; i < args.length; i++) {
                if (SHELL_OPS.has(args[i])) { insertAt = i; break; }
            }

            let merged = false;
            for (let i = 1; i < insertAt; i++) {
                if (args[i] === "--features") {
                    const existing = args[i + 1] || "";
                    const need = wanted.split(",").filter((f) => f && !existing.split(",").includes(f));
                    if (need.length === 0) {
                        console.log(`[ort_env] → features already cover ${wanted}, skipping`);
                    } else {
                        args[i + 1] = existing ? `${existing},${need.join(",")}` : need.join(",");
                        console.log(`[ort_env] → appending ${need.join(",")} to existing --features`);
                    }
                    merged = true;
                    break;
                }
            }
            if (!merged) {
                args.splice(insertAt, 0, "--features", wanted);
                console.log(`[ort_env] → injecting --features ${wanted}`);
            }
        }
    } else if (isCargoBuild) {
        console.log(`[ort_env] → command does not target acowork-embed, skipping feature injection`);
    }
}

const shell = isWin ? "cmd.exe" : "/bin/sh";
const shellFlag = isWin ? "/c" : "-c";
const cmd = args.join(" ");

console.log(`[ort_env] $ ${cmd}\n`);

const child = spawn(shell, [shellFlag, cmd], { env, stdio: "inherit" });
child.on("exit", (code, signal) => {
    if (signal) {
        process.kill(process.pid, signal);
    }
    process.exit(code ?? 1);
});
