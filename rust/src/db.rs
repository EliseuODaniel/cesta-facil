use crate::normalizer::normalize_text;
use crate::stores::StoreConfig;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct ProductUpsertInput {
    pub store_id: String,
    pub external_id: String,
    pub ean: Option<String>,
    pub raw_name: String,
    pub normalized_name: String,
    pub brand: Option<String>,
    pub category: Option<String>,
    pub pack_qty: Option<f64>,
    pub pack_unit: Option<String>,
    pub price_cents: i64,
    pub list_price_cents: Option<i64>,
    pub price_per_base_unit: Option<f64>,
    pub base_unit_label: Option<String>,
    pub available: bool,
    pub image_url: Option<String>,
    pub product_url: Option<String>,
    pub source: String,
    pub updated_at: String,
}

#[derive(Debug, Clone)]
pub struct CrawlRunInput {
    pub city_id: String,
    pub crawl_mode: String,
    pub started_at: String,
    pub finished_at: String,
    pub duration_ms: i64,
    pub requests_count: i64,
    pub bytes_downloaded: i64,
    pub products_upserted: i64,
    pub peak_rss_mb: f64,
    pub stores_ok: i64,
    pub status: String,
}

#[derive(Debug, Clone)]
pub struct SearchEventInput {
    pub city_id: String,
    pub basket_id: String,
    pub query_text: String,
    pub normalized_query: String,
    pub matched_ean: Option<String>,
    pub best_price_cents: Option<i64>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SponsoredCoupon {
    pub id: i64,
    pub store_id: String,
    pub store_name: String,
    pub title: String,
    pub min_basket_cents: i64,
    pub discount_cents: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreStatsRow {
    pub id: String,
    pub city_id: String,
    pub name: String,
    pub city: String,
    pub postal_code: String,
    pub region_id: Option<String>,
    pub last_crawled_at: Option<String>,
    pub product_count: i64,
    pub available_count: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct LastCrawlRunRow {
    pub id: i64,
    pub city_id: String,
    pub crawl_mode: String,
    pub started_at: String,
    pub finished_at: String,
    pub duration_ms: i64,
    pub requests_count: i64,
    pub bytes_downloaded: i64,
    pub products_upserted: i64,
    pub peak_rss_mb: f64,
    pub stores_ok: i64,
    pub status: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogStats {
    pub city_id: String,
    pub total_products: i64,
    pub available_products: i64,
    pub distinct_eans: i64,
    #[serde(rename = "sharedEans2Plus")]
    pub shared_eans_2_plus: i64,
    #[serde(rename = "sharedEans3Plus")]
    pub shared_eans_3_plus: i64,
    pub db_size_bytes: u64,
    pub by_store: Vec<StoreStatsRow>,
    pub last_run: Option<LastCrawlRunRow>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TopSearchedRow {
    pub query: String,
    pub search_count: i64,
    pub unique_baskets: i64,
    pub avg_best_price_reais: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PriceSpreadRow {
    pub ean: String,
    pub product_name: String,
    pub store_count: i64,
    pub min_price_cents: i64,
    pub max_price_cents: i64,
    pub spread_pct: f64,
    pub cheapest_store: String,
    pub priciest_store: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreCompetitivenessRow {
    pub store_id: String,
    pub store_name: String,
    pub comparable_skus: i64,
    pub wins_count: i64,
    pub win_rate_pct: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PriceReportRow {
    pub id: i64,
    pub city_id: String,
    pub store_id: String,
    pub store_name: String,
    pub raw_name: String,
    pub app_price_cents: i64,
    pub shelf_price_cents: i64,
    pub diff_cents: i64,
    pub note: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct B2BInsights {
    pub city_id: String,
    pub top_searched: Vec<TopSearchedRow>,
    pub top_price_spreads: Vec<PriceSpreadRow>,
    pub store_competitiveness: Vec<StoreCompetitivenessRow>,
    pub recent_price_reports: Vec<PriceReportRow>,
    pub price_reports_count: i64,
    pub compliance_note: &'static str,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UserReceiptSummary {
    pub id: String,
    pub city_id: String,
    pub store_name: String,
    pub store_cnpj: Option<String>,
    pub access_key: Option<String>,
    pub uf: Option<String>,
    pub total_cents: i64,
    pub item_count: i64,
    pub issued_at: Option<String>,
    pub source: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpendingSummary {
    pub receipt_count: i64,
    pub total_spent_cents: i64,
    pub total_items: i64,
    pub receipts: Vec<UserReceiptSummary>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductSuggestion {
    pub label: String,
    pub min_price_cents: i64,
    pub store_count: i64,
}

pub fn default_db_path() -> PathBuf {
    if let Ok(env_path) = std::env::var("CESTA_DB_PATH") {
        if !env_path.trim().is_empty() {
            return PathBuf::from(env_path);
        }
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let candidate_local = cwd.join("data").join("cesta.db");
    let candidate_parent = cwd.join("..").join("data").join("cesta.db");
    if candidate_local.exists() {
        return candidate_local;
    }
    if candidate_parent.exists() {
        return candidate_parent;
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("data")
        .join("cesta.db")
}

fn configure_and_init(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "
        PRAGMA journal_mode = WAL;
        PRAGMA synchronous = NORMAL;
        PRAGMA foreign_keys = ON;
        PRAGMA temp_store = MEMORY;
        PRAGMA busy_timeout = 5000;

        CREATE TABLE IF NOT EXISTS stores (
          id TEXT PRIMARY KEY,
          city_id TEXT NOT NULL,
          name TEXT NOT NULL,
          city TEXT NOT NULL,
          postal_code TEXT NOT NULL,
          region_id TEXT,
          last_crawled_at TEXT
        );

        CREATE INDEX IF NOT EXISTS idx_stores_city ON stores(city_id);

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
          source TEXT NOT NULL DEFAULT 'vtex_api',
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
          city_id TEXT NOT NULL DEFAULT 'all',
          crawl_mode TEXT NOT NULL DEFAULT 'hybrid',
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
          city_id TEXT NOT NULL DEFAULT 'curitiba-pr',
          basket_id TEXT NOT NULL,
          query_text TEXT NOT NULL,
          normalized_query TEXT NOT NULL,
          matched_ean TEXT,
          best_price_cents INTEGER,
          created_at TEXT NOT NULL
        );

        CREATE INDEX IF NOT EXISTS idx_search_events_city_query
          ON search_events(city_id, normalized_query, created_at);

        CREATE TABLE IF NOT EXISTS sponsored_coupons (
          id INTEGER PRIMARY KEY AUTOINCREMENT,
          store_id TEXT NOT NULL,
          title TEXT NOT NULL,
          min_basket_cents INTEGER NOT NULL,
          discount_cents INTEGER NOT NULL,
          active INTEGER NOT NULL DEFAULT 1,
          UNIQUE(store_id, title)
        );

        CREATE TABLE IF NOT EXISTS user_receipts (
          id TEXT PRIMARY KEY,
          city_id TEXT NOT NULL,
          store_name TEXT NOT NULL,
          store_cnpj TEXT,
          access_key TEXT UNIQUE,
          uf TEXT,
          total_cents INTEGER NOT NULL,
          item_count INTEGER NOT NULL,
          issued_at TEXT,
          source TEXT NOT NULL,
          created_at TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS user_receipt_items (
          id INTEGER PRIMARY KEY AUTOINCREMENT,
          receipt_id TEXT NOT NULL,
          raw_name TEXT NOT NULL,
          normalized_name TEXT NOT NULL,
          ean TEXT,
          quantity REAL NOT NULL,
          unit_price_cents INTEGER NOT NULL,
          total_price_cents INTEGER NOT NULL
        );

        CREATE INDEX IF NOT EXISTS idx_receipt_items_receipt ON user_receipt_items(receipt_id);

        CREATE TABLE IF NOT EXISTS price_reports (
          id INTEGER PRIMARY KEY AUTOINCREMENT,
          city_id TEXT NOT NULL,
          store_id TEXT NOT NULL,
          raw_name TEXT NOT NULL,
          app_price_cents INTEGER NOT NULL,
          shelf_price_cents INTEGER NOT NULL,
          note TEXT,
          created_at TEXT NOT NULL
        );

        CREATE INDEX IF NOT EXISTS idx_price_reports_city ON price_reports(city_id, created_at);

        CREATE TABLE IF NOT EXISTS feed_sources (
          id TEXT PRIMARY KEY,
          city_id TEXT NOT NULL,
          store_id TEXT NOT NULL,
          store_name TEXT NOT NULL,
          feed_url TEXT NOT NULL,
          format TEXT NOT NULL DEFAULT 'auto',
          enabled INTEGER NOT NULL DEFAULT 1,
          last_etag TEXT,
          last_hash TEXT,
          last_synced_at TEXT,
          last_items_count INTEGER NOT NULL DEFAULT 0,
          last_error TEXT
        );

        CREATE TABLE IF NOT EXISTS flyer_sources (
          id TEXT PRIMARY KEY,
          city_id TEXT NOT NULL,
          store_id TEXT NOT NULL,
          store_name TEXT NOT NULL,
          source_url TEXT NOT NULL,
          enabled INTEGER NOT NULL DEFAULT 1,
          last_synced_at TEXT,
          last_items_count INTEGER NOT NULL DEFAULT 0,
          last_error TEXT
        );

        CREATE TABLE IF NOT EXISTS flyer_ingestions (
          sha256 TEXT PRIMARY KEY,
          source_id TEXT NOT NULL,
          asset_url TEXT NOT NULL,
          model_used TEXT NOT NULL,
          items_extracted INTEGER NOT NULL,
          processed_at TEXT NOT NULL
        );

        INSERT OR IGNORE INTO flyer_sources (id, city_id, store_id, store_name, source_url, enabled)
        VALUES
          ('flyer-cwb-rioverde', 'curitiba-pr', 'cwb-rioverde', 'Rio Verde', 'https://www.rederioverde.com.br/ofertas', 1),
          ('flyer-cwb-max', 'curitiba-pr', 'cwb-maxatacadista', 'Max Atacadista', 'https://www.maxatacadista.com.br/lojas/encartes-e-videos/', 1);
        ",
    )
}

pub fn open_db(path: &Path) -> rusqlite::Result<Connection> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = fs::create_dir_all(parent);
        }
    }
    let conn = Connection::open(path)?;
    configure_and_init(&conn)?;
    Ok(conn)
}

#[cfg(test)]
pub fn open_memory_db() -> rusqlite::Result<Connection> {
    let conn = Connection::open_in_memory()?;
    configure_and_init(&conn)?;
    Ok(conn)
}

pub fn seed_stores_and_coupons(conn: &mut Connection, stores: &[StoreConfig]) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    {
        let mut upsert_store = tx.prepare(
            "INSERT INTO stores (id, city_id, name, city, postal_code)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET
               city_id = excluded.city_id,
               name = excluded.name,
               city = excluded.city,
               postal_code = excluded.postal_code",
        )?;
        for s in stores {
            upsert_store.execute(params![s.id, s.city_id, s.name, s.city, s.postal_code])?;
        }

        let mut upsert_coupon = tx.prepare(
            "INSERT INTO sponsored_coupons (store_id, title, min_basket_cents, discount_cents, active)
             VALUES (?1, ?2, ?3, ?4, 1)
             ON CONFLICT(store_id, title) DO NOTHING",
        )?;
        upsert_coupon.execute(params![
            "cwb-festval",
            "Cupom Festval 1a Compra (Demo Retail Media)",
            15000_i64,
            1500_i64
        ])?;
        upsert_coupon.execute(params![
            "cwb-angeloni",
            "Cashback Clube Angeloni (Demo Retail Media)",
            12000_i64,
            1000_i64
        ])?;
        upsert_coupon.execute(params![
            "cpq-covabra",
            "Cupom Boas-Vindas Covabra (Demo Retail Media)",
            15000_i64,
            1500_i64
        ])?;
        upsert_coupon.execute(params![
            "cpq-savegnago",
            "Cashback Ganha Mais Savegnago (Demo Retail Media)",
            12000_i64,
            1000_i64
        ])?;
    }
    tx.commit()
}

pub fn update_store_crawl_meta(
    conn: &Connection,
    store_id: &str,
    region_id: Option<&str>,
    crawled_at: &str,
) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE stores SET region_id = ?1, last_crawled_at = ?2 WHERE id = ?3",
        params![region_id, crawled_at, store_id],
    )?;
    Ok(())
}

pub fn upsert_products_batch(
    conn: &mut Connection,
    items: &[ProductUpsertInput],
) -> rusqlite::Result<(i64, i64)> {
    if items.is_empty() {
        return Ok((0, 0));
    }

    let tx = conn.transaction()?;
    let mut upserted = 0_i64;
    let mut history_logged = 0_i64;

    {
        let mut select_existing = tx.prepare(
            "SELECT id, normalized_name, brand, category, ean, price_cents
             FROM products WHERE store_id = ?1 AND external_id = ?2",
        )?;
        let mut insert_prod = tx.prepare(
            "INSERT INTO products (
               store_id, external_id, ean, raw_name, normalized_name, brand, category,
               pack_qty, pack_unit, price_cents, list_price_cents, price_per_base_unit,
               base_unit_label, available, image_url, product_url, source, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
        )?;
        let mut update_prod = tx.prepare(
            "UPDATE products SET
               ean = ?1, raw_name = ?2, normalized_name = ?3, brand = ?4, category = ?5,
               pack_qty = ?6, pack_unit = ?7, price_cents = ?8, list_price_cents = ?9,
               price_per_base_unit = ?10, base_unit_label = ?11, available = ?12,
               image_url = ?13, product_url = ?14, source = ?15, updated_at = ?16
             WHERE id = ?17",
        )?;
        let mut delete_fts = tx.prepare(
            "INSERT INTO products_fts(products_fts, rowid, normalized_name, brand, category, ean)
             VALUES ('delete', ?1, ?2, ?3, ?4, ?5)",
        )?;
        let mut insert_fts = tx.prepare(
            "INSERT INTO products_fts(rowid, normalized_name, brand, category, ean)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        let mut insert_history = tx.prepare(
            "INSERT INTO price_history (store_id, external_id, ean, price_cents, captured_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;

        for p in items {
            let existing: Option<(i64, String, Option<String>, Option<String>, Option<String>, i64)> =
                select_existing
                    .query_row(params![p.store_id, p.external_id], |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                        ))
                    })
                    .optional()?;

            let brand_norm = p.brand.as_deref().map(normalize_text).unwrap_or_default();
            let cat_norm = p.category.as_deref().map(normalize_text).unwrap_or_default();
            let ean_str = p.ean.as_deref().unwrap_or("");
            let avail_int = if p.available { 1_i64 } else { 0_i64 };

            if let Some((ex_id, ex_norm, ex_brand, ex_cat, ex_ean, ex_price)) = existing {
                let ex_brand_norm = ex_brand.as_deref().map(normalize_text).unwrap_or_default();
                let ex_cat_norm = ex_cat.as_deref().map(normalize_text).unwrap_or_default();
                delete_fts.execute(params![
                    ex_id,
                    ex_norm,
                    ex_brand_norm,
                    ex_cat_norm,
                    ex_ean.as_deref().unwrap_or("")
                ])?;
                update_prod.execute(params![
                    p.ean,
                    p.raw_name,
                    p.normalized_name,
                    p.brand,
                    p.category,
                    p.pack_qty,
                    p.pack_unit,
                    p.price_cents,
                    p.list_price_cents,
                    p.price_per_base_unit,
                    p.base_unit_label,
                    avail_int,
                    p.image_url,
                    p.product_url,
                    p.source,
                    p.updated_at,
                    ex_id
                ])?;
                insert_fts.execute(params![ex_id, p.normalized_name, brand_norm, cat_norm, ean_str])?;
                if ex_price != p.price_cents {
                    insert_history.execute(params![
                        p.store_id,
                        p.external_id,
                        p.ean,
                        p.price_cents,
                        p.updated_at
                    ])?;
                    history_logged += 1;
                }
            } else {
                insert_prod.execute(params![
                    p.store_id,
                    p.external_id,
                    p.ean,
                    p.raw_name,
                    p.normalized_name,
                    p.brand,
                    p.category,
                    p.pack_qty,
                    p.pack_unit,
                    p.price_cents,
                    p.list_price_cents,
                    p.price_per_base_unit,
                    p.base_unit_label,
                    avail_int,
                    p.image_url,
                    p.product_url,
                    p.source,
                    p.updated_at
                ])?;
                let row_id = tx.last_insert_rowid();
                insert_fts.execute(params![row_id, p.normalized_name, brand_norm, cat_norm, ean_str])?;
                insert_history.execute(params![
                    p.store_id,
                    p.external_id,
                    p.ean,
                    p.price_cents,
                    p.updated_at
                ])?;
                history_logged += 1;
            }
            upserted += 1;
        }
    }

    tx.commit()?;
    Ok((upserted, history_logged))
}

pub fn record_crawl_run(conn: &Connection, run: &CrawlRunInput) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO crawl_runs (
           city_id, crawl_mode, started_at, finished_at, duration_ms, requests_count,
           bytes_downloaded, products_upserted, peak_rss_mb, stores_ok, status
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            run.city_id,
            run.crawl_mode,
            run.started_at,
            run.finished_at,
            run.duration_ms,
            run.requests_count,
            run.bytes_downloaded,
            run.products_upserted,
            run.peak_rss_mb,
            run.stores_ok,
            run.status
        ],
    )?;
    Ok(())
}

pub fn log_search_events(conn: &mut Connection, events: &[SearchEventInput]) -> rusqlite::Result<()> {
    if events.is_empty() {
        return Ok(());
    }
    let tx = conn.transaction()?;
    {
        let mut stmt = tx.prepare(
            "INSERT INTO search_events (city_id, basket_id, query_text, normalized_query, matched_ean, best_price_cents, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        for ev in events {
            stmt.execute(params![
                ev.city_id,
                ev.basket_id,
                ev.query_text,
                ev.normalized_query,
                ev.matched_ean,
                ev.best_price_cents,
                ev.created_at
            ])?;
        }
    }
    tx.commit()
}

pub fn get_active_sponsored_coupons(
    conn: &Connection,
    city_id: &str,
) -> rusqlite::Result<Vec<SponsoredCoupon>> {
    let mut stmt = conn.prepare(
        "SELECT c.id, c.store_id, s.name, c.title, c.min_basket_cents, c.discount_cents
         FROM sponsored_coupons c
         JOIN stores s ON s.id = c.store_id
         WHERE c.active = 1 AND s.city_id = ?1
         ORDER BY c.discount_cents DESC",
    )?;
    let rows = stmt.query_map(params![city_id], |r| {
        Ok(SponsoredCoupon {
            id: r.get(0)?,
            store_id: r.get(1)?,
            store_name: r.get(2)?,
            title: r.get(3)?,
            min_basket_cents: r.get(4)?,
            discount_cents: r.get(5)?,
        })
    })?;
    rows.collect()
}

pub fn get_catalog_stats(
    conn: &Connection,
    db_path: Option<&Path>,
    city_id: Option<&str>,
) -> rusqlite::Result<CatalogStats> {
    let effective_city = city_id.filter(|c| *c != "all");

    let (total_products, available_products, distinct_eans): (i64, i64, i64) = match effective_city {
        Some(cid) => conn.query_row(
            "SELECT
               COUNT(p.id),
               COALESCE(SUM(CASE WHEN p.available = 1 THEN 1 ELSE 0 END), 0),
               COUNT(DISTINCT CASE WHEN p.ean IS NOT NULL AND p.available = 1 THEN p.ean END)
             FROM products p
             JOIN stores s ON s.id = p.store_id
             WHERE s.city_id = ?1",
            params![cid],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?,
        None => conn.query_row(
            "SELECT
               COUNT(*),
               COALESCE(SUM(CASE WHEN available = 1 THEN 1 ELSE 0 END), 0),
               COUNT(DISTINCT CASE WHEN ean IS NOT NULL AND available = 1 THEN ean END)
             FROM products",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?,
    };

    let shared_eans_2_plus: i64 = match effective_city {
        Some(cid) => conn.query_row(
            "SELECT COUNT(*) FROM (
               SELECT p.ean FROM products p
               JOIN stores s ON s.id = p.store_id
               WHERE s.city_id = ?1 AND p.ean IS NOT NULL AND p.available = 1
               GROUP BY p.ean HAVING COUNT(DISTINCT p.store_id) >= 2
             )",
            params![cid],
            |r| r.get(0),
        )?,
        None => conn.query_row(
            "SELECT COUNT(*) FROM (
               SELECT ean FROM products
               WHERE ean IS NOT NULL AND available = 1
               GROUP BY ean HAVING COUNT(DISTINCT store_id) >= 2
             )",
            [],
            |r| r.get(0),
        )?,
    };

    let shared_eans_3_plus: i64 = match effective_city {
        Some(cid) => conn.query_row(
            "SELECT COUNT(*) FROM (
               SELECT p.ean FROM products p
               JOIN stores s ON s.id = p.store_id
               WHERE s.city_id = ?1 AND p.ean IS NOT NULL AND p.available = 1
               GROUP BY p.ean HAVING COUNT(DISTINCT p.store_id) >= 3
             )",
            params![cid],
            |r| r.get(0),
        )?,
        None => conn.query_row(
            "SELECT COUNT(*) FROM (
               SELECT ean FROM products
               WHERE ean IS NOT NULL AND available = 1
               GROUP BY ean HAVING COUNT(DISTINCT store_id) >= 3
             )",
            [],
            |r| r.get(0),
        )?,
    };

    let by_store: Vec<StoreStatsRow> = match effective_city {
        Some(cid) => {
            let mut stmt = conn.prepare(
                "SELECT
                   s.id, s.city_id, s.name, s.city, s.postal_code, s.region_id, s.last_crawled_at,
                   COUNT(p.id),
                   COALESCE(SUM(CASE WHEN p.available = 1 THEN 1 ELSE 0 END), 0)
                 FROM stores s
                 LEFT JOIN products p ON p.store_id = s.id
                 WHERE s.city_id = ?1
                 GROUP BY s.id
                 ORDER BY s.name ASC",
            )?;
            let rows = stmt.query_map(params![cid], |r| {
                Ok(StoreStatsRow {
                    id: r.get(0)?,
                    city_id: r.get(1)?,
                    name: r.get(2)?,
                    city: r.get(3)?,
                    postal_code: r.get(4)?,
                    region_id: r.get(5)?,
                    last_crawled_at: r.get(6)?,
                    product_count: r.get(7)?,
                    available_count: r.get(8)?,
                })
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        }
        None => {
            let mut stmt = conn.prepare(
                "SELECT
                   s.id, s.city_id, s.name, s.city, s.postal_code, s.region_id, s.last_crawled_at,
                   COUNT(p.id),
                   COALESCE(SUM(CASE WHEN p.available = 1 THEN 1 ELSE 0 END), 0)
                 FROM stores s
                 LEFT JOIN products p ON p.store_id = s.id
                 GROUP BY s.id
                 ORDER BY s.city_id ASC, s.name ASC",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok(StoreStatsRow {
                    id: r.get(0)?,
                    city_id: r.get(1)?,
                    name: r.get(2)?,
                    city: r.get(3)?,
                    postal_code: r.get(4)?,
                    region_id: r.get(5)?,
                    last_crawled_at: r.get(6)?,
                    product_count: r.get(7)?,
                    available_count: r.get(8)?,
                })
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        }
    };

    let last_run: Option<LastCrawlRunRow> = match effective_city {
        Some(cid) => conn
            .query_row(
                "SELECT id, city_id, crawl_mode, started_at, finished_at, duration_ms, requests_count,
                        bytes_downloaded, products_upserted, peak_rss_mb, stores_ok, status
                 FROM crawl_runs
                 WHERE city_id = ?1 OR city_id = 'all'
                 ORDER BY id DESC LIMIT 1",
                params![cid],
                |r| {
                    Ok(LastCrawlRunRow {
                        id: r.get(0)?,
                        city_id: r.get(1)?,
                        crawl_mode: r.get(2)?,
                        started_at: r.get(3)?,
                        finished_at: r.get(4)?,
                        duration_ms: r.get(5)?,
                        requests_count: r.get(6)?,
                        bytes_downloaded: r.get(7)?,
                        products_upserted: r.get(8)?,
                        peak_rss_mb: r.get(9)?,
                        stores_ok: r.get(10)?,
                        status: r.get(11)?,
                    })
                },
            )
            .optional()?,
        None => conn
            .query_row(
                "SELECT id, city_id, crawl_mode, started_at, finished_at, duration_ms, requests_count,
                        bytes_downloaded, products_upserted, peak_rss_mb, stores_ok, status
                 FROM crawl_runs ORDER BY id DESC LIMIT 1",
                [],
                |r| {
                    Ok(LastCrawlRunRow {
                        id: r.get(0)?,
                        city_id: r.get(1)?,
                        crawl_mode: r.get(2)?,
                        started_at: r.get(3)?,
                        finished_at: r.get(4)?,
                        duration_ms: r.get(5)?,
                        requests_count: r.get(6)?,
                        bytes_downloaded: r.get(7)?,
                        products_upserted: r.get(8)?,
                        peak_rss_mb: r.get(9)?,
                        stores_ok: r.get(10)?,
                        status: r.get(11)?,
                    })
                },
            )
            .optional()?,
    };

    let db_size_bytes = db_path
        .and_then(|p| fs::metadata(p).ok())
        .map(|m| m.len())
        .unwrap_or(0);

    Ok(CatalogStats {
        city_id: effective_city.unwrap_or("all").to_string(),
        total_products,
        available_products,
        distinct_eans,
        shared_eans_2_plus,
        shared_eans_3_plus,
        db_size_bytes,
        by_store,
        last_run,
    })
}

pub fn insert_price_report(
    conn: &Connection,
    city_id: &str,
    store_id: &str,
    raw_name: &str,
    app_price_cents: i64,
    shelf_price_cents: i64,
    note: Option<&str>,
    created_at: &str,
) -> rusqlite::Result<i64> {
    conn.execute(
        "INSERT INTO price_reports (city_id, store_id, raw_name, app_price_cents, shelf_price_cents, note, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            city_id,
            store_id,
            raw_name,
            app_price_cents,
            shelf_price_cents,
            note,
            created_at
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn get_spending_summary(conn: &Connection, city_id: &str) -> rusqlite::Result<SpendingSummary> {
    let (receipt_count, total_spent_cents, total_items): (i64, i64, i64) = conn.query_row(
        "SELECT
           COUNT(*),
           COALESCE(SUM(total_cents), 0),
           COALESCE(SUM(item_count), 0)
         FROM user_receipts
         WHERE city_id = ?1",
        params![city_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;

    let mut stmt = conn.prepare(
        "SELECT id, city_id, store_name, store_cnpj, access_key, uf, total_cents, item_count, issued_at, source, created_at
         FROM user_receipts
         WHERE city_id = ?1
         ORDER BY created_at DESC
         LIMIT 20",
    )?;
    let receipts = stmt
        .query_map(params![city_id], |r| {
            Ok(UserReceiptSummary {
                id: r.get(0)?,
                city_id: r.get(1)?,
                store_name: r.get(2)?,
                store_cnpj: r.get(3)?,
                access_key: r.get(4)?,
                uf: r.get(5)?,
                total_cents: r.get(6)?,
                item_count: r.get(7)?,
                issued_at: r.get(8)?,
                source: r.get(9)?,
                created_at: r.get(10)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    Ok(SpendingSummary {
        receipt_count,
        total_spent_cents,
        total_items,
        receipts,
    })
}

pub fn get_b2b_insights(conn: &Connection, city_id: &str) -> rusqlite::Result<B2BInsights> {
    let mut top_stmt = conn.prepare(
        "SELECT
           normalized_query,
           COUNT(*),
           COUNT(DISTINCT basket_id),
           ROUND(AVG(best_price_cents) / 100.0, 2)
         FROM search_events
         WHERE city_id = ?1
         GROUP BY normalized_query
         ORDER BY COUNT(*) DESC, normalized_query ASC
         LIMIT 15",
    )?;
    let top_searched: Vec<TopSearchedRow> = top_stmt
        .query_map(params![city_id], |r| {
            Ok(TopSearchedRow {
                query: r.get(0)?,
                search_count: r.get(1)?,
                unique_baskets: r.get(2)?,
                avg_best_price_reais: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut spread_stmt = conn.prepare(
        "SELECT
           p.ean,
           MIN(p.raw_name),
           COUNT(DISTINCT p.store_id),
           MIN(p.price_cents),
           MAX(p.price_cents),
           ROUND((MAX(p.price_cents) - MIN(p.price_cents)) * 100.0 / MIN(p.price_cents), 1),
           (SELECT s2.name FROM products p2 JOIN stores s2 ON s2.id = p2.store_id
            WHERE p2.ean = p.ean AND s2.city_id = ?1 AND p2.available = 1 ORDER BY p2.price_cents ASC LIMIT 1),
           (SELECT s3.name FROM products p3 JOIN stores s3 ON s3.id = p3.store_id
            WHERE p3.ean = p.ean AND s3.city_id = ?1 AND p3.available = 1 ORDER BY p3.price_cents DESC LIMIT 1)
         FROM products p
         JOIN stores s ON s.id = p.store_id
         WHERE s.city_id = ?1 AND p.ean IS NOT NULL AND p.available = 1 AND p.price_cents > 0
         GROUP BY p.ean
         HAVING COUNT(DISTINCT p.store_id) >= 2 AND MAX(p.price_cents) > MIN(p.price_cents)
         ORDER BY (MAX(p.price_cents) - MIN(p.price_cents)) DESC
         LIMIT 15",
    )?;
    let top_price_spreads: Vec<PriceSpreadRow> = spread_stmt
        .query_map(params![city_id], |r| {
            Ok(PriceSpreadRow {
                ean: r.get(0)?,
                product_name: r.get(1)?,
                store_count: r.get(2)?,
                min_price_cents: r.get(3)?,
                max_price_cents: r.get(4)?,
                spread_pct: r.get(5)?,
                cheapest_store: r.get(6)?,
                priciest_store: r.get(7)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut comp_stmt = conn.prepare(
        "WITH shared AS (
           SELECT p.ean, MIN(p.price_cents) AS min_price
           FROM products p
           JOIN stores s ON s.id = p.store_id
           WHERE s.city_id = ?1 AND p.ean IS NOT NULL AND p.available = 1 AND p.price_cents > 0
           GROUP BY p.ean
           HAVING COUNT(DISTINCT p.store_id) >= 2
         ),
         winners AS (
           SELECT p.store_id, p.ean,
                  CASE WHEN p.price_cents = sh.min_price THEN 1 ELSE 0 END AS is_cheapest
           FROM products p
           JOIN stores s ON s.id = p.store_id
           JOIN shared sh ON sh.ean = p.ean
           WHERE s.city_id = ?1 AND p.available = 1
         )
         SELECT
           s.id,
           s.name,
           COUNT(DISTINCT w.ean),
           COALESCE(SUM(w.is_cheapest), 0),
           COALESCE(ROUND(SUM(w.is_cheapest) * 100.0 / NULLIF(COUNT(DISTINCT w.ean), 0), 1), 0.0) AS win_rate_pct
         FROM stores s
         LEFT JOIN winners w ON w.store_id = s.id
         WHERE s.city_id = ?1
         GROUP BY s.id
         ORDER BY win_rate_pct DESC",
    )?;
    let store_competitiveness: Vec<StoreCompetitivenessRow> = comp_stmt
        .query_map(params![city_id], |r| {
            Ok(StoreCompetitivenessRow {
                store_id: r.get(0)?,
                store_name: r.get(1)?,
                comparable_skus: r.get(2)?,
                wins_count: r.get(3)?,
                win_rate_pct: r.get(4)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let price_reports_count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM price_reports WHERE city_id = ?1",
        params![city_id],
        |r| r.get(0),
    )?;

    let mut rep_stmt = conn.prepare(
        "SELECT
           pr.id, pr.city_id, pr.store_id, COALESCE(s.name, pr.store_id),
           pr.raw_name, pr.app_price_cents, pr.shelf_price_cents,
           (pr.shelf_price_cents - pr.app_price_cents) AS diff_cents,
           pr.note, pr.created_at
         FROM price_reports pr
         LEFT JOIN stores s ON s.id = pr.store_id
         WHERE pr.city_id = ?1
         ORDER BY pr.id DESC
         LIMIT 10",
    )?;
    let recent_price_reports: Vec<PriceReportRow> = rep_stmt
        .query_map(params![city_id], |r| {
            Ok(PriceReportRow {
                id: r.get(0)?,
                city_id: r.get(1)?,
                store_id: r.get(2)?,
                store_name: r.get(3)?,
                raw_name: r.get(4)?,
                app_price_cents: r.get(5)?,
                shelf_price_cents: r.get(6)?,
                diff_cents: r.get(7)?,
                note: r.get(8)?,
                created_at: r.get(9)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    Ok(B2BInsights {
        city_id: city_id.to_string(),
        top_searched,
        top_price_spreads,
        store_competitiveness,
        recent_price_reports,
        price_reports_count,
        compliance_note: "Dados agregados, estatisticos e obtidos exclusivamente de ofertas publicas de e-commerce e cupons enviados voluntariamente. Nenhum dado concorrencial privado ou futuro entre redes e compartilhado (compliance CADE).",
    })
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedSourceRow {
    pub id: String,
    pub city_id: String,
    pub store_id: String,
    pub store_name: String,
    pub feed_url: String,
    pub format: String,
    pub enabled: bool,
    pub last_etag: Option<String>,
    pub last_hash: Option<String>,
    pub last_synced_at: Option<String>,
    pub last_items_count: i64,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FlyerSourceRow {
    pub id: String,
    pub city_id: String,
    pub store_id: String,
    pub store_name: String,
    pub source_url: String,
    pub enabled: bool,
    pub last_synced_at: Option<String>,
    pub last_items_count: i64,
    pub last_error: Option<String>,
}

pub fn upsert_feed_source(
    conn: &Connection,
    id: &str,
    city_id: &str,
    store_id: &str,
    store_name: &str,
    feed_url: &str,
    format: &str,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO feed_sources (id, city_id, store_id, store_name, feed_url, format, enabled)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1)
         ON CONFLICT(id) DO UPDATE SET
           city_id = excluded.city_id,
           store_id = excluded.store_id,
           store_name = excluded.store_name,
           feed_url = excluded.feed_url,
           format = excluded.format,
           enabled = 1",
        params![id, city_id, store_id, store_name, feed_url, format],
    )?;
    Ok(())
}

pub fn list_feed_sources(
    conn: &Connection,
    city_id: Option<&str>,
) -> rusqlite::Result<Vec<FeedSourceRow>> {
    let eff = city_id.filter(|c| *c != "all");
    let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<FeedSourceRow> {
        let enabled_int: i64 = r.get(6)?;
        Ok(FeedSourceRow {
            id: r.get(0)?,
            city_id: r.get(1)?,
            store_id: r.get(2)?,
            store_name: r.get(3)?,
            feed_url: r.get(4)?,
            format: r.get(5)?,
            enabled: enabled_int != 0,
            last_etag: r.get(7)?,
            last_hash: r.get(8)?,
            last_synced_at: r.get(9)?,
            last_items_count: r.get(10)?,
            last_error: r.get(11)?,
        })
    };

    if let Some(cid) = eff {
        let mut stmt = conn.prepare(
            "SELECT id, city_id, store_id, store_name, feed_url, format, enabled,
                    last_etag, last_hash, last_synced_at, last_items_count, last_error
             FROM feed_sources WHERE city_id = ?1 ORDER BY store_name ASC",
        )?;
        let rows = stmt.query_map(params![cid], map_row)?;
        rows.collect()
    } else {
        let mut stmt = conn.prepare(
            "SELECT id, city_id, store_id, store_name, feed_url, format, enabled,
                    last_etag, last_hash, last_synced_at, last_items_count, last_error
             FROM feed_sources ORDER BY city_id ASC, store_name ASC",
        )?;
        let rows = stmt.query_map([], map_row)?;
        rows.collect()
    }
}

pub fn delete_feed_source(conn: &Connection, id: &str) -> rusqlite::Result<usize> {
    conn.execute("DELETE FROM feed_sources WHERE id = ?1", params![id])
}

pub fn update_feed_sync_status(
    conn: &Connection,
    id: &str,
    etag: Option<&str>,
    hash: Option<&str>,
    synced_at: &str,
    items_count: i64,
    error: Option<&str>,
) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE feed_sources SET
           last_etag = COALESCE(?1, last_etag),
           last_hash = COALESCE(?2, last_hash),
           last_synced_at = ?3,
           last_items_count = ?4,
           last_error = ?5
         WHERE id = ?6",
        params![etag, hash, synced_at, items_count, error, id],
    )?;
    Ok(())
}

pub fn upsert_flyer_source(
    conn: &Connection,
    id: &str,
    city_id: &str,
    store_id: &str,
    store_name: &str,
    source_url: &str,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO flyer_sources (id, city_id, store_id, store_name, source_url, enabled)
         VALUES (?1, ?2, ?3, ?4, ?5, 1)
         ON CONFLICT(id) DO UPDATE SET
           city_id = excluded.city_id,
           store_id = excluded.store_id,
           store_name = excluded.store_name,
           source_url = excluded.source_url,
           enabled = 1",
        params![id, city_id, store_id, store_name, source_url],
    )?;
    Ok(())
}

pub fn list_flyer_sources(
    conn: &Connection,
    city_id: Option<&str>,
) -> rusqlite::Result<Vec<FlyerSourceRow>> {
    let eff = city_id.filter(|c| *c != "all");
    let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<FlyerSourceRow> {
        let enabled_int: i64 = r.get(5)?;
        Ok(FlyerSourceRow {
            id: r.get(0)?,
            city_id: r.get(1)?,
            store_id: r.get(2)?,
            store_name: r.get(3)?,
            source_url: r.get(4)?,
            enabled: enabled_int != 0,
            last_synced_at: r.get(6)?,
            last_items_count: r.get(7)?,
            last_error: r.get(8)?,
        })
    };

    if let Some(cid) = eff {
        let mut stmt = conn.prepare(
            "SELECT id, city_id, store_id, store_name, source_url, enabled,
                    last_synced_at, last_items_count, last_error
             FROM flyer_sources WHERE city_id = ?1 ORDER BY store_name ASC",
        )?;
        let rows = stmt.query_map(params![cid], map_row)?;
        rows.collect()
    } else {
        let mut stmt = conn.prepare(
            "SELECT id, city_id, store_id, store_name, source_url, enabled,
                    last_synced_at, last_items_count, last_error
             FROM flyer_sources ORDER BY city_id ASC, store_name ASC",
        )?;
        let rows = stmt.query_map([], map_row)?;
        rows.collect()
    }
}

pub fn delete_flyer_source(conn: &Connection, id: &str) -> rusqlite::Result<usize> {
    conn.execute("DELETE FROM flyer_sources WHERE id = ?1", params![id])
}

pub fn update_flyer_sync_status(
    conn: &Connection,
    id: &str,
    synced_at: &str,
    items_count: i64,
    error: Option<&str>,
) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE flyer_sources SET
           last_synced_at = ?1,
           last_items_count = ?2,
           last_error = ?3
         WHERE id = ?4",
        params![synced_at, items_count, error, id],
    )?;
    Ok(())
}

pub fn is_flyer_hash_processed(conn: &Connection, sha256: &str) -> rusqlite::Result<bool> {
    let found: Option<String> = conn
        .query_row(
            "SELECT sha256 FROM flyer_ingestions WHERE sha256 = ?1",
            params![sha256],
            |r| r.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

pub fn record_flyer_ingestion(
    conn: &Connection,
    sha256: &str,
    source_id: &str,
    asset_url: &str,
    model_used: &str,
    items_extracted: i64,
    processed_at: &str,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO flyer_ingestions (
           sha256, source_id, asset_url, model_used, items_extracted, processed_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            sha256,
            source_id,
            asset_url,
            model_used,
            items_extracted,
            processed_at
        ],
    )?;
    Ok(())
}

pub fn suggest_products(
    conn: &Connection,
    city_id: &str,
    query: &str,
    limit: usize,
) -> rusqlite::Result<Vec<ProductSuggestion>> {
    let norm = normalize_text(query);
    let tokens: Vec<String> = norm
        .split_whitespace()
        .map(|w| w.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>())
        .filter(|w| w.len() >= 2)
        .take(4)
        .collect();
    if tokens.is_empty() {
        return Ok(Vec::new());
    }

    let match_expr = tokens
        .iter()
        .map(|t| format!("normalized_name:{t}*"))
        .collect::<Vec<_>>()
        .join(" ");
    let prefix_pat = format!("{}%", tokens[0]);
    let lim = limit.clamp(1, 8) as i64;

    let mut stmt = conn.prepare(
        "SELECT
           MIN(p.raw_name) AS label,
           MIN(p.price_cents) AS min_price_cents,
           COUNT(DISTINCT p.store_id) AS store_count,
           MAX(CASE WHEN p.normalized_name LIKE ?4 THEN 1 ELSE 0 END) AS starts_with
         FROM products_fts f
         JOIN products p ON p.id = f.rowid
         JOIN stores s ON s.id = p.store_id
         WHERE products_fts MATCH ?1
           AND s.city_id = ?2
           AND p.available = 1
           AND p.price_cents > 0
         GROUP BY p.normalized_name
         ORDER BY starts_with DESC, store_count DESC, min_price_cents ASC
         LIMIT ?3",
    )?;

    let rows = stmt.query_map(params![match_expr, city_id, lim, prefix_pat], |r| {
        Ok(ProductSuggestion {
            label: r.get(0)?,
            min_price_cents: r.get(1)?,
            store_count: r.get(2)?,
        })
    })?;
    rows.collect()
}
