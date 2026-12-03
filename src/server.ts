import fs from "node:fs";
import http, { type IncomingMessage, type ServerResponse } from "node:http";
import path from "node:path";
import type { DatabaseSync } from "node:sqlite";
import { crawlCuritiba } from "./collector.ts";
import { getB2BInsights, getCatalogStats } from "./db.ts";
import { compareBasket } from "./optimizer.ts";

function sendJson(res: ServerResponse, status: number, payload: unknown): void {
  const body = JSON.stringify(payload);
  res.writeHead(status, {
    "Content-Type": "application/json; charset=utf-8",
    "Cache-Control": "no-store",
  });
  res.end(body);
}

function readJsonBody(req: IncomingMessage, maxBytes = 64 * 1024): Promise<unknown> {
  return new Promise((resolve, reject) => {
    const chunks: Buffer[] = [];
    let total = 0;
    req.on("data", (chunk: Buffer) => {
      total += chunk.length;
      if (total > maxBytes) {
        reject(new Error("Payload excedeu o limite permitido"));
        req.destroy();
        return;
      }
      chunks.push(chunk);
    });
    req.on("end", () => {
      const raw = Buffer.concat(chunks).toString("utf8").trim();
      if (!raw) {
        resolve({});
        return;
      }
      try {
        resolve(JSON.parse(raw));
      } catch {
        reject(new Error("JSON invalido"));
      }
    });
    req.on("error", reject);
  });
}

export function createAppServer(db: DatabaseSync, dbPath?: string) {
  const publicHtmlPath = path.resolve(import.meta.dirname, "..", "public", "index.html");
  let crawlInFlight: Promise<unknown> | null = null;

  return http.createServer(async (req, res) => {
    const url = new URL(req.url ?? "/", "http://127.0.0.1");
    const method = req.method ?? "GET";

    try {
      if (method === "GET" && url.pathname === "/") {
        const html = fs.readFileSync(publicHtmlPath, "utf8");
        res.writeHead(200, { "Content-Type": "text/html; charset=utf-8" });
        res.end(html);
        return;
      }

      if (method === "GET" && url.pathname === "/api/stats") {
        sendJson(res, 200, getCatalogStats(db, dbPath));
        return;
      }

      if (method === "GET" && url.pathname === "/api/b2b/insights") {
        sendJson(res, 200, getB2BInsights(db));
        return;
      }

      if (method === "POST" && url.pathname === "/api/compare") {
        const body = (await readJsonBody(req)) as {
          items?: unknown;
          mode?: unknown;
          transportCostReais?: unknown;
        };
        const items = Array.isArray(body.items)
          ? body.items.filter((x): x is string => typeof x === "string")
          : [];
        if (items.length === 0) {
          sendJson(res, 400, { error: "Envie ao menos 1 item na lista." });
          return;
        }
        const mode = body.mode === "mesmo_ean" ? "mesmo_ean" : "equivalente";
        const transportReais =
          typeof body.transportCostReais === "number" && Number.isFinite(body.transportCostReais)
            ? Math.max(0, body.transportCostReais)
            : 12;
        const result = compareBasket(db, items, {
          mode,
          transportCostCents: Math.round(transportReais * 100),
          logTelemetry: true,
        });
        sendJson(res, 200, result);
        return;
      }

      if (method === "POST" && url.pathname === "/api/crawl") {
        if (crawlInFlight) {
          sendJson(res, 409, { error: "Coleta ja esta em andamento. Aguarde concluir." });
          return;
        }
        crawlInFlight = crawlCuritiba(db);
        try {
          const report = await crawlInFlight;
          sendJson(res, 200, { report, stats: getCatalogStats(db, dbPath) });
        } finally {
          crawlInFlight = null;
        }
        return;
      }

      sendJson(res, 404, { error: "Rota nao encontrada" });
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      sendJson(res, 500, { error: msg });
    }
  });
}

export function startServer(
  db: DatabaseSync,
  dbPath?: string,
  port = Number(process.env.PORT ?? 3456),
): Promise<http.Server> {
  const server = createAppServer(db, dbPath);
  return new Promise((resolve) => {
    server.listen(port, "127.0.0.1", () => {
      resolve(server);
    });
  });
}
