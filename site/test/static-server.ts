import { createServer } from "node:http";
import type { Server } from "node:http";
import { readFile, stat } from "node:fs/promises";
import { extname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

export const dist = fileURLToPath(new URL("../dist", import.meta.url));

const mimeTypes: Readonly<Record<string, string>> = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".webp": "image/webp",
  ".woff2": "font/woff2",
  ".xml": "application/xml; charset=utf-8",
  ".txt": "text/plain; charset=utf-8",
  ".md": "text/markdown; charset=utf-8",
  ".gz": "application/gzip",
};

export interface StaticServer {
  readonly origin: string;
  close(): Promise<void>;
}

const resolveAsset = async (pathname: string): Promise<{ file: string; status: number }> => {
  const decoded = decodeURIComponent(pathname);
  const safe = resolve(dist, `.${decoded}`);
  if (!safe.startsWith(dist)) return { file: join(dist, "404.html"), status: 404 };

  try {
    const info = await stat(safe);
    if (info.isFile()) return { file: safe, status: 200 };
    if (info.isDirectory()) {
      const indexFile = join(safe, "index.html");
      const indexInfo = await stat(indexFile);
      if (indexInfo.isFile()) return { file: indexFile, status: 200 };
    }
  } catch {
    return { file: join(dist, "404.html"), status: 404 };
  }
  return { file: join(dist, "404.html"), status: 404 };
};

export const serveDist = async (): Promise<StaticServer> => {
  const server: Server = createServer(async (req, res) => {
    const url = new URL(req.url ?? "/", "http://127.0.0.1");
    const { file, status } = await resolveAsset(url.pathname);
    try {
      const data = await readFile(file);
      const contentType = mimeTypes[extname(file)] ?? "application/octet-stream";
      res.writeHead(status, { "Content-Type": contentType });
      res.end(req.method === "HEAD" ? undefined : data);
    } catch {
      res.writeHead(404, { "Content-Type": "text/plain; charset=utf-8" });
      res.end("Not found");
    }
  });

  await new Promise<void>((resolveListen) => {
    server.listen(0, "127.0.0.1", () => resolveListen());
  });
  const address = server.address();
  if (address === null || typeof address === "string") throw new Error("Failed to bind static test server.");

  return {
    origin: `http://127.0.0.1:${address.port}`,
    close: () =>
      new Promise<void>((resolveClose, rejectClose) => {
        server.close((err) => (err ? rejectClose(err) : resolveClose()));
      }),
  };
};
