import { spawn, type ChildProcess } from "node:child_process";
import { once } from "node:events";
import * as fs from "node:fs";
import * as http from "node:http";
import type { AddressInfo } from "node:net";
import * as os from "node:os";
import * as path from "node:path";

export const REPO_ROOT = path.resolve(__dirname, "..", "..");
export const WEB_DIST = path.join(REPO_ROOT, "apps", "web", "dist");
export const MOBILE_DIST = path.join(REPO_ROOT, "apps", "mobile", "dist");
export const SCREENSHOT_DIR =
  process.env.IWR_SCREENSHOT_DIR || path.join(REPO_ROOT, "test-results", "screenshots");

fs.mkdirSync(SCREENSHOT_DIR, { recursive: true });

export interface HeadlessStatus {
  port: number;
  fingerprint: string;
  tempPassword: string;
  addrs: string[];
}

export interface LiveHarness {
  tmpDir: string;
  hostDlDir: string;
  controllerDlDir: string;
  inputLogFile: string;
  host: HeadlessStatus;
  uiOrigin: string;
  stop: () => Promise<void>;
  killHostAbruptly: () => Promise<void>;
}

const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

function resolveHostBinary(): string {
  const exe = process.platform === "win32" ? "iwRemote.exe" : "iwRemote";
  const candidates = [
    path.join(REPO_ROOT, "target", "release", exe),
    path.join(REPO_ROOT, "release", exe),
    path.join(REPO_ROOT, "target", "debug", exe),
  ];
  for (const candidate of candidates) {
    if (fs.existsSync(candidate)) {
      return candidate;
    }
  }
  throw new Error(
    `iwRemote host binary not found. Checked: ${candidates.join(", ")}. Build with cargo build --release -p iwr-desktop.`,
  );
}

function mimeForExt(filePath: string): string {
  const ext = path.extname(filePath).toLowerCase();
  switch (ext) {
    case ".html":
      return "text/html; charset=utf-8";
    case ".js":
    case ".mjs":
      return "text/javascript; charset=utf-8";
    case ".css":
      return "text/css; charset=utf-8";
    case ".svg":
      return "image/svg+xml";
    case ".png":
      return "image/png";
    case ".jpg":
    case ".jpeg":
      return "image/jpeg";
    case ".json":
    case ".map":
      return "application/json; charset=utf-8";
    case ".woff2":
      return "font/woff2";
    case ".ico":
      return "image/x-icon";
    default:
      return "application/octet-stream";
  }
}

function uniqueDestPath(dir: string, rawName: string): string {
  const baseName = path.basename(rawName).replace(/[<>:"/\\|?*\x00-\x1f]/g, "_") || "download.bin";
  const first = path.join(dir, baseName);
  if (!fs.existsSync(first)) return first;
  const ext = path.extname(baseName);
  const stem = ext ? baseName.slice(0, -ext.length) : baseName;
  for (let n = 1; n <= 999; n++) {
    const next = path.join(dir, `${stem} (${n})${ext}`);
    if (!fs.existsSync(next)) return next;
  }
  return path.join(dir, `${stem}-${Date.now()}${ext}`);
}

async function readRequestBody(req: http.IncomingMessage): Promise<Buffer> {
  const chunks: Buffer[] = [];
  for await (const chunk of req) {
    chunks.push(Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk));
  }
  return Buffer.concat(chunks);
}

function serveStaticFromRoot(rootDir: string, relReqPath: string, res: http.ServerResponse): void {
  const cleanRel = decodeURIComponent(relReqPath.split("?")[0] || "/").replace(/^\/+/, "");
  const normalizedRoot = path.resolve(rootDir);
  const candidate = path.resolve(normalizedRoot, cleanRel || "index.html");
  if (candidate !== normalizedRoot && !candidate.startsWith(normalizedRoot + path.sep)) {
    res.writeHead(403, { "Content-Type": "text/plain; charset=utf-8" });
    res.end("Forbidden");
    return;
  }

  let targetFile = candidate;
  if (!fs.existsSync(targetFile) || fs.statSync(targetFile).isDirectory()) {
    targetFile = path.join(normalizedRoot, "index.html");
  }
  if (!fs.existsSync(targetFile)) {
    res.writeHead(404, { "Content-Type": "text/plain; charset=utf-8" });
    res.end("Missing dist/index.html");
    return;
  }

  const data = fs.readFileSync(targetFile);
  res.writeHead(200, {
    "Content-Type": mimeForExt(targetFile),
    "Cache-Control": "no-store",
  });
  res.end(data);
}

export async function startLiveHarness(opts?: { keepTempPassword?: boolean }): Promise<LiveHarness> {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "iwr-v3-e2e-"));
  const dataDir = path.join(tmpDir, "host-data");
  const hostDlDir = path.join(tmpDir, "host-downloads");
  const controllerDlDir = path.join(tmpDir, "controller-downloads");
  const statusFile = path.join(tmpDir, "status.json");
  const inputLogFile = path.join(tmpDir, "fake-input.jsonl");

  fs.mkdirSync(dataDir, { recursive: true });
  fs.mkdirSync(hostDlDir, { recursive: true });
  fs.mkdirSync(controllerDlDir, { recursive: true });

  if (opts?.keepTempPassword) {
    fs.writeFileSync(
      path.join(dataDir, "settings.json"),
      JSON.stringify(
        {
          listenPort: 21120,
          lanDiscovery: true,
          deviceName: "Studio-Host",
          language: "zh-CN",
          theme: "dark",
          allowIncoming: true,
          acceptMethods: { password: true, approve: true },
          tempPasswordPolicy: "never",
          permanentPasswordSet: false,
          defaultPermissions: { control: true, clipboard: true, files: true, audio: true },
          quality: { preset: "balanced", codec: "auto" },
          autoStart: false,
          shareAudio: true,
          clipboardSync: true,
          viewer: { scaleMode: "fit", showStats: false, touchMode: "touchpad", keyboardPopupMode: "auto" },
        },
        null,
        2,
      ),
    );
  }

  const activeDownloads = new Map<string, Buffer[]>();

  const server = http.createServer(async (req, res) => {
    try {
      const urlPath = (req.url || "/").split("?")[0] || "/";
      if (req.method === "POST" && urlPath === "/__e2e/native-download") {
        const raw = await readRequestBody(req);
        const body = JSON.parse(raw.toString("utf8")) as {
          op: string;
          params?: Record<string, unknown>;
        };
        const p = body.params ?? {};
        const downloadId = String(p.downloadId ?? "");
        const name = String(p.name ?? "download.bin");

        if (body.op === "files.saveDownloadChunk") {
          const chunk = Buffer.from(String(p.chunkBase64 ?? ""), "base64");
          const list = activeDownloads.get(downloadId) ?? [];
          list.push(chunk);
          activeDownloads.set(downloadId, list);
          res.writeHead(200, { "Content-Type": "application/json" });
          res.end(JSON.stringify({ written: chunk.length }));
          return;
        }
        if (body.op === "files.finishDownload") {
          const chunks = activeDownloads.get(downloadId) ?? [];
          activeDownloads.delete(downloadId);
          const dest = uniqueDestPath(controllerDlDir, name);
          fs.writeFileSync(dest, Buffer.concat(chunks));
          res.writeHead(200, { "Content-Type": "application/json" });
          res.end(JSON.stringify({ path: dest }));
          return;
        }
        if (body.op === "files.abortDownload") {
          activeDownloads.delete(downloadId);
          res.writeHead(200, { "Content-Type": "application/json" });
          res.end(JSON.stringify({ ok: true }));
          return;
        }
        res.writeHead(200, { "Content-Type": "application/json" });
        res.end(JSON.stringify({ ok: true }));
        return;
      }

      if (urlPath === "/mobile" || urlPath.startsWith("/mobile/")) {
        const sub = urlPath.slice("/mobile".length) || "/";
        serveStaticFromRoot(MOBILE_DIST, sub, res);
        return;
      }

      serveStaticFromRoot(WEB_DIST, urlPath, res);
    } catch (err) {
      res.writeHead(500, { "Content-Type": "text/plain; charset=utf-8" });
      res.end(err instanceof Error ? err.message : String(err));
    }
  });

  await new Promise<void>((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => resolve());
  });
  const uiPort = (server.address() as AddressInfo).port;
  const uiOrigin = `http://127.0.0.1:${uiPort}`;

  const binPath = resolveHostBinary();
  let stderrBuf = "";
  const child: ChildProcess = spawn(
    binPath,
    [
      "--headless-host",
      "--port",
      "0",
      "--data-dir",
      dataDir,
      "--status-file",
      statusFile,
      "--download-dir",
      hostDlDir,
      "--fake-capture",
      "--fake-vdd",
      "--fake-windows",
      "--fake-input-log",
      inputLogFile,
    ],
    {
      cwd: REPO_ROOT,
      stdio: ["ignore", "pipe", "pipe"],
      windowsHide: true,
      env: {
        ...process.env,
        IWR_FAKE_SNUG_COMPANION: process.env.IWR_FAKE_SNUG_COMPANION ?? "0",
      },
    },
  );

  child.stderr?.on("data", (chunk: Buffer) => {
    stderrBuf += chunk.toString("utf8");
  });

  const killHostAbruptly = async () => {
    if (child.exitCode === null && !child.killed) {
      child.kill("SIGKILL");
      await Promise.race([once(child, "exit").catch(() => {}), sleep(3_000)]);
    }
  };

  const cleanup = async () => {
    await new Promise<void>((resolve) => server.close(() => resolve()));
    if (child.exitCode === null && !child.killed) {
      child.kill();
      await Promise.race([once(child, "exit").catch(() => {}), sleep(3_000)]);
    }
    try {
      fs.rmSync(tmpDir, { recursive: true, force: true });
    } catch {
      // Ignore transient Windows file handle release delay
    }
  };

  try {
    let parsedStatus: HeadlessStatus | null = null;
    const deadline = Date.now() + 15_000;
    while (Date.now() < deadline) {
      if (child.exitCode !== null) {
        throw new Error(`iwRemote --headless-host exited prematurely (${child.exitCode}): ${stderrBuf}`);
      }
      if (fs.existsSync(statusFile)) {
        try {
          const raw = fs.readFileSync(statusFile, "utf8");
          const candidate = JSON.parse(raw) as HeadlessStatus;
          if (
            candidate &&
            typeof candidate.port === "number" &&
            candidate.port > 0 &&
            /^[0-9a-f]{16}$/.test(candidate.fingerprint) &&
            typeof candidate.tempPassword === "string" &&
            candidate.tempPassword.length === 6
          ) {
            parsedStatus = candidate;
            break;
          }
        } catch {
          // Wait for atomic rename completion
        }
      }
      await sleep(60);
    }

    if (!parsedStatus) {
      throw new Error(`Timed out waiting for headless status file at ${statusFile}. Stderr: ${stderrBuf}`);
    }

    let healthy = false;
    const healthUrl = `http://127.0.0.1:${parsedStatus.port}/healthz`;
    while (Date.now() < deadline) {
      try {
        const res = await fetch(healthUrl);
        if (res.status === 200) {
          const json = (await res.json()) as { ok?: boolean; proto?: number };
          if (json.ok === true && json.proto === 3) {
            healthy = true;
            break;
          }
        }
      } catch {
        // Retry until listener ready
      }
      await sleep(60);
    }

    if (!healthy) {
      throw new Error(`GET ${healthUrl} did not return 200 {"ok":true,"proto":3}`);
    }

    return {
      tmpDir,
      hostDlDir,
      controllerDlDir,
      inputLogFile,
      host: parsedStatus,
      uiOrigin,
      stop: cleanup,
      killHostAbruptly,
    };
  } catch (err) {
    await cleanup();
    throw err;
  }
}
