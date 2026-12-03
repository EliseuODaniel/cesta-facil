import fs from "node:fs";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import type { StoreConfig } from "./stores.ts";
import { normalizeText } from "./normalizer.ts";

export interface ProductUpsertInput {
  storeId: string;
  externalId: string;
  ean: string | null;
  rawName: string;
  normalizedName: string;
  brand: string | null;
  category: string | null;
  packQty: number | null;
  packUnit: string | null;
  priceCents: number;
  listPriceCents: number | null;
  pricePerBaseUnit: number | null;
  baseUnitLabel: string | null;
  available: boolean;
  imageUrl: string | null;
  productUrl: string | null;
  updatedAt: string;
}

export interface CrawlRunInput {
  startedAt: string;
  finishedAt: string;
  durationMs: number;
  requestsCount: number;
  bytesDownloaded: number;
  productsUpserted: number;
  peakRssMb: number;
  storesOk: number;
  status: string;
}

export interface SearchEventInput {
  basketId: string;
  queryText: string;
  normalizedQuery: string;
  matchedEan: string | null;
  bestPriceCents: number | null;
  createdAt: string;
}

export interface SponsoredCoupon {
  id: number;
  storeId: string;
  storeName: string;
  title: string;
  minBasketCents: number;
  discountCents: number;
}

export function getDefaultDbPath(): string {
  return path.resolve(import.meta.dirname, "..", "data", "curitiba.db");
}

export function openDb(dbPath: string = getDefaultDbPath()): DatabaseSync {
  if (dbPath !== ":memory:") {
    fs.mkdirSync(path.dirname(dbPath), { recursive: true });
  }
  const db = new DatabaseSync(dbPath);
  db.exec(`
    PRAGMA journal_mode = WAL;
    PRAGMA synchronous = NORMAL;
    PRAGMA foreign_keys = ON;
    PRAGMA temp_store = MEMORY;

    CREATE TABLE IF NOT EXISTS stores (
      id TEXT PRIMARY KEY,
      name TEXT NOT NULL,
      city TEXT NOT NULL,
      postal_code TEXT NOT NULL,
      region_id TEXT,
      last_crawled_at TEXT
    );

    CREATE TABLE IF NOT EXISTS products (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      store_id TEXT NOT NULL,
      external_id TEXT NOT NULL,
      ean TEXT,
      raw_name TEXT NOT NULL,
      normalized_name TEXT NOT NULL,
      brand TEXT,
      category TEXT,
      pack_qty REAL,
      pack_unit TEXT,
      price_cents INTEGER NOT NULL,
      list_price_cents INTEGER,
      price_per_base_unit REAL,
      base_unit_label TEXT,
      available INTEGER NOT NULL,
      image_url TEXT,
      product_url TEXT,
      updated_at TEXT NOT NULL,
      UNIQUE(store_id, external_id)
    );

    CREATE INDEX IF NOT EXISTS idx_products_ean ON products(ean);
    CREATE INDEX IF NOT EXISTS idx_products_store_avail ON products(store_id, available);
    CREATE INDEX IF NOT EXISTS idx_products_updated ON products(updated_at);

    CREATE VIRTUAL TABLE IF NOT EXISTS products_fts USING fts5(
      normalized_name,
      brand,
      category,
      ean,
      content='products',
      content_rowid='id',
      tokenize='unicode61 remove_diacritics 2'
    );

    CREATE TABLE IF NOT EXISTS price_history (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      store_id TEXT NOT NULL,
      external_id TEXT NOT NULL,
      ean TEXT,
      price_cents INTEGER NOT NULL,
      captured_at TEXT NOT NULL
    );

    CREATE INDEX IF NOT EXISTS idx_price_history_lookup
      ON price_history(store_id, external_id, captured_at);

    CREATE TABLE IF NOT EXISTS crawl_runs (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      started_at TEXT NOT NULL,
      finished_at TEXT NOT NULL,
      duration_ms INTEGER NOT NULL,
      requests_count INTEGER NOT NULL,
      bytes_downloaded INTEGER NOT NULL,
      products_upserted INTEGER NOT NULL,
      peak_rss_mb REAL NOT NULL,
      stores_ok INTEGER NOT NULL,
      status TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS search_events (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      basket_id TEXT NOT NULL,
      query_text TEXT NOT NULL,
      normalized_query TEXT NOT NULL,
      matched_ean TEXT,
      best_price_cents INTEGER,
      created_at TEXT NOT NULL
    );

    CREATE INDEX IF NOT EXISTS idx_search_events_query
      ON search_events(normalized_query, created_at);

    CREATE TABLE IF NOT EXISTS sponsored_coupons (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      store_id TEXT NOT NULL,
      title TEXT NOT NULL,
      min_basket_cents INTEGER NOT NULL,
      discount_cents INTEGER NOT NULL,
      active INTEGER NOT NULL DEFAULT 1,
      UNIQUE(store_id, title)
    );
  `);

  return db;
}

export function seedStoresAndCoupons(db: DatabaseSync, stores: readonly StoreConfig[]): void {
  const upsertStore = db.prepare(`
    INSERT INTO stores (id, name, city, postal_code)
    VALUES (?, ?, ?, ?)
    ON CONFLICT(id) DO UPDATE SET
      name = excluded.name,
      city = excluded.city,
      postal_code = excluded.postal_code
  `);

  const upsertCoupon = db.prepare(`
    INSERT INTO sponsored_coupons (store_id, title, min_basket_cents, discount_cents, active)
    VALUES (?, ?, ?, ?, 1)
    ON CONFLICT(store_id, title) DO NOTHING
  `);

  db.exec("BEGIN");
  try {
    for (const s of stores) {
      upsertStore.run(s.id, s.name, s.city, s.postalCode);
    }
    upsertCoupon.run("festval", "Cupom Festval 1a Compra (Demo Retail Media)", 15000, 1500);
    upsertCoupon.run("angeloni", "Cashback Clube Angeloni (Demo Retail Media)", 12000, 1000);
    db.exec("COMMIT");
  } catch (err) {
    db.exec("ROLLBACK");
    throw err;
  }
}

export function updateStoreCrawlMeta(
  db: DatabaseSync,
  storeId: string,
  regionId: string | null,
  crawledAt: string,
): void {
  db.prepare(`
    UPDATE stores SET region_id = ?, last_crawled_at = ? WHERE id = ?
  `).run(regionId, crawledAt, storeId);
}

export function upsertProductsBatch(
  db: DatabaseSync,
  items: readonly ProductUpsertInput[],
): { upserted: number; historyLogged: number } {
  if (items.length === 0) return { upserted: 0, historyLogged: 0 };

  const selectExisting = db.prepare(`
    SELECT id, normalized_name, brand, category, ean, price_cents
    FROM products
    WHERE store_id = ? AND external_id = ?
  `);

  const insertProd = db.prepare(`
    INSERT INTO products (
      store_id, external_id, ean, raw_name, normalized_name, brand, category,
      pack_qty, pack_unit, price_cents, list_price_cents, price_per_base_unit,
      base_unit_label, available, image_url, product_url, updated_at
    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
  `);

  const updateProd = db.prepare(`
    UPDATE products SET
      ean = ?, raw_name = ?, normalized_name = ?, brand = ?, category = ?,
      pack_qty = ?, pack_unit = ?, price_cents = ?, list_price_cents = ?,
      price_per_base_unit = ?, base_unit_label = ?, available = ?,
      image_url = ?, product_url = ?, updated_at = ?
    WHERE id = ?
  `);

  const deleteFts = db.prepare(`
    INSERT INTO products_fts(products_fts, rowid, normalized_name, brand, category, ean)
    VALUES ('delete', ?, ?, ?, ?, ?)
  `);

  const insertFts = db.prepare(`
    INSERT INTO products_fts(rowid, normalized_name, brand, category, ean)
    VALUES (?, ?, ?, ?, ?)
  `);

  const insertHistory = db.prepare(`
    INSERT INTO price_history (store_id, external_id, ean, price_cents, captured_at)
    VALUES (?, ?, ?, ?, ?)
  `);

  let upserted = 0;
  let historyLogged = 0;

  db.exec("BEGIN");
  try {
    for (const p of items) {
      const existing = selectExisting.get(p.storeId, p.externalId) as
        | {
            id: number;
            normalized_name: string;
            brand: string | null;
            category: string | null;
            ean: string | null;
            price_cents: number;
          }
        | undefined;

      const brandNorm = p.brand ? normalizeText(p.brand) : "";
      const catNorm = p.category ? normalizeText(p.category) : "";
      const eanStr = p.ean ?? "";

      if (existing) {
        deleteFts.run(
          existing.id,
          existing.normalized_name,
          existing.brand ? normalizeText(existing.brand) : "",
          existing.category ? normalizeText(existing.category) : "",
          existing.ean ?? "",
        );
        updateProd.run(
          p.ean,
          p.rawName,
          p.normalizedName,
          p.brand,
          p.category,
          p.packQty,
          p.packUnit,
          p.priceCents,
          p.listPriceCents,
          p.pricePerBaseUnit,
          p.baseUnitLabel,
          p.available ? 1 : 0,
          p.imageUrl,
          p.productUrl,
          p.updatedAt,
          existing.id,
        );
        insertFts.run(existing.id, p.normalizedName, brandNorm, catNorm, eanStr);
        if (existing.price_cents !== p.priceCents) {
          insertHistory.run(p.storeId, p.externalId, p.ean, p.priceCents, p.updatedAt);
          historyLogged += 1;
        }
      } else {
        const res = insertProd.run(
          p.storeId,
          p.externalId,
          p.ean,
          p.rawName,
          p.normalizedName,
          p.brand,
          p.category,
          p.packQty,
          p.packUnit,
          p.priceCents,
          p.listPriceCents,
          p.pricePerBaseUnit,
          p.baseUnitLabel,
          p.available ? 1 : 0,
          p.imageUrl,
          p.productUrl,
          p.updatedAt,
        );
        const rowId = Number(res.lastInsertRowid);
        insertFts.run(rowId, p.normalizedName, brandNorm, catNorm, eanStr);
        insertHistory.run(p.storeId, p.externalId, p.ean, p.priceCents, p.updatedAt);
        historyLogged += 1;
      }
      upserted += 1;
    }
    db.exec("COMMIT");
  } catch (err) {
    db.exec("ROLLBACK");
    throw err;
  }

  return { upserted, historyLogged };
}

export function recordCrawlRun(db: DatabaseSync, run: CrawlRunInput): void {
  db.prepare(`
    INSERT INTO crawl_runs (
      started_at, finished_at, duration_ms, requests_count,
      bytes_downloaded, products_upserted, peak_rss_mb, stores_ok, status
    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
  `).run(
    run.startedAt,
    run.finishedAt,
    run.durationMs,
    run.requestsCount,
    run.bytesDownloaded,
    run.productsUpserted,
    run.peakRssMb,
    run.storesOk,
    run.status,
  );
}

export function logSearchEvents(db: DatabaseSync, events: readonly SearchEventInput[]): void {
  if (events.length === 0) return;
  const stmt = db.prepare(`
    INSERT INTO search_events (basket_id, query_text, normalized_query, matched_ean, best_price_cents, created_at)
    VALUES (?, ?, ?, ?, ?, ?)
  `);
  db.exec("BEGIN");
  try {
    for (const ev of events) {
      stmt.run(ev.basketId, ev.queryText, ev.normalizedQuery, ev.matchedEan, ev.bestPriceCents, ev.createdAt);
    }
    db.exec("COMMIT");
  } catch (err) {
    db.exec("ROLLBACK");
    throw err;
  }
}

export function getActiveSponsoredCoupons(db: DatabaseSync): SponsoredCoupon[] {
  const rows = db.prepare(`
    SELECT c.id, c.store_id, s.name AS store_name, c.title, c.min_basket_cents, c.discount_cents
    FROM sponsored_coupons c
    JOIN stores s ON s.id = c.store_id
    WHERE c.active = 1
    ORDER BY c.discount_cents DESC
  `).all() as Array<{
    id: number;
    store_id: string;
    store_name: string;
    title: string;
    min_basket_cents: number;
    discount_cents: number;
  }>;

  return rows.map((r) => ({
    id: r.id,
    storeId: r.store_id,
    storeName: r.store_name,
    title: r.title,
    minBasketCents: r.min_basket_cents,
    discountCents: r.discount_cents,
  }));
}

export function getCatalogStats(db: DatabaseSync, dbPath?: string) {
  const totals = db.prepare(`
    SELECT
      COUNT(*) AS totalProducts,
      SUM(CASE WHEN available = 1 THEN 1 ELSE 0 END) AS availableProducts,
      COUNT(DISTINCT CASE WHEN ean IS NOT NULL AND available = 1 THEN ean END) AS distinctEans
    FROM products
  `).get() as { totalProducts: number; availableProducts: number | null; distinctEans: number };

  const sharedEansRow = db.prepare(`
    SELECT COUNT(*) AS sharedEans FROM (
      SELECT ean
      FROM products
      WHERE ean IS NOT NULL AND available = 1
      GROUP BY ean
      HAVING COUNT(DISTINCT store_id) >= 2
    )
  `).get() as { sharedEans: number };

  const shared3PlusRow = db.prepare(`
    SELECT COUNT(*) AS shared3Plus FROM (
      SELECT ean
      FROM products
      WHERE ean IS NOT NULL AND available = 1
      GROUP BY ean
      HAVING COUNT(DISTINCT store_id) >= 3
    )
  `).get() as { shared3Plus: number };

  const byStore = db.prepare(`
    SELECT
      s.id,
      s.name,
      s.city,
      s.postal_code AS postalCode,
      s.region_id AS regionId,
      s.last_crawled_at AS lastCrawledAt,
      COUNT(p.id) AS productCount,
      SUM(CASE WHEN p.available = 1 THEN 1 ELSE 0 END) AS availableCount
    FROM stores s
    LEFT JOIN products p ON p.store_id = s.id
    GROUP BY s.id
    ORDER BY s.name ASC
  `).all();

  const lastRun = db.prepare(`
    SELECT * FROM crawl_runs ORDER BY id DESC LIMIT 1
  `).get() ?? null;

  let dbSizeBytes = 0;
  if (dbPath && dbPath !== ":memory:" && fs.existsSync(dbPath)) {
    dbSizeBytes = fs.statSync(dbPath).size;
  }

  return {
    totalProducts: totals.totalProducts,
    availableProducts: totals.availableProducts ?? 0,
    distinctEans: totals.distinctEans,
    sharedEans2Plus: sharedEansRow.sharedEans,
    sharedEans3Plus: shared3PlusRow.shared3Plus,
    dbSizeBytes,
    byStore,
    lastRun,
  };
}

export function getB2BInsights(db: DatabaseSync) {
  const topSearched = db.prepare(`
    SELECT
      normalized_query AS query,
      COUNT(*) AS searchCount,
      COUNT(DISTINCT basket_id) AS uniqueBaskets,
      ROUND(AVG(best_price_cents) / 100.0, 2) AS avgBestPriceReais
    FROM search_events
    GROUP BY normalized_query
    ORDER BY searchCount DESC, normalized_query ASC
    LIMIT 15
  `).all();

  const topPriceSpreads = db.prepare(`
    SELECT
      p.ean,
      MIN(p.raw_name) AS productName,
      COUNT(DISTINCT p.store_id) AS storeCount,
      MIN(p.price_cents) AS minPriceCents,
      MAX(p.price_cents) AS maxPriceCents,
      ROUND((MAX(p.price_cents) - MIN(p.price_cents)) * 100.0 / MIN(p.price_cents), 1) AS spreadPct,
      (SELECT s.name FROM products p2 JOIN stores s ON s.id = p2.store_id
       WHERE p2.ean = p.ean AND p2.available = 1 ORDER BY p2.price_cents ASC LIMIT 1) AS cheapestStore,
      (SELECT s.name FROM products p3 JOIN stores s ON s.id = p3.store_id
       WHERE p3.ean = p.ean AND p3.available = 1 ORDER BY p3.price_cents DESC LIMIT 1) AS priciestStore
    FROM products p
    WHERE p.ean IS NOT NULL AND p.available = 1 AND p.price_cents > 0
    GROUP BY p.ean
    HAVING COUNT(DISTINCT p.store_id) >= 2 AND MAX(p.price_cents) > MIN(p.price_cents)
    ORDER BY (MAX(p.price_cents) - MIN(p.price_cents)) DESC
    LIMIT 15
  `).all();

  const storeCompetitiveness = db.prepare(`
    WITH shared AS (
      SELECT ean, MIN(price_cents) AS min_price
      FROM products
      WHERE ean IS NOT NULL AND available = 1 AND price_cents > 0
      GROUP BY ean
      HAVING COUNT(DISTINCT store_id) >= 2
    ),
    winners AS (
      SELECT p.store_id, p.ean,
             CASE WHEN p.price_cents = sh.min_price THEN 1 ELSE 0 END AS is_cheapest
      FROM products p
      JOIN shared sh ON sh.ean = p.ean
      WHERE p.available = 1
    )
    SELECT
      s.id AS storeId,
      s.name AS storeName,
      COUNT(DISTINCT w.ean) AS comparableSkus,
      SUM(w.is_cheapest) AS winsCount,
      ROUND(SUM(w.is_cheapest) * 100.0 / NULLIF(COUNT(DISTINCT w.ean), 0), 1) AS winRatePct
    FROM stores s
    LEFT JOIN winners w ON w.store_id = s.id
    GROUP BY s.id
    ORDER BY winRatePct DESC
  `).all();

  return {
    topSearched,
    topPriceSpreads,
    storeCompetitiveness,
    complianceNote:
      "Dados agregados, estatisticos e obtidos exclusivamente de ofertas publicas de e-commerce. Nenhum dado concorrencial privado ou futuro entre redes e compartilhado (compliance CADE).",
  };
}
