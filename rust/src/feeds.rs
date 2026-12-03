use crate::collector::build_http_client;
use crate::db::{
    list_feed_sources, update_feed_sync_status, upsert_products_batch, FeedSourceRow,
    ProductUpsertInput,
};
use crate::normalizer::{
    compute_price_per_base_unit, extract_pack_info, normalize_text, validate_ean,
};
use crate::stores::find_city;
use chrono::Utc;
use flate2::read::GzDecoder;
use reqwest::header::{ETAG, IF_NONE_MATCH, USER_AGENT};
use reqwest::StatusCode;
use rusqlite::{params, Connection};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedSyncItemReport {
    pub id: String,
    pub city_id: String,
    pub store_id: String,
    pub store_name: String,
    pub status: &'static str,
    pub items_upserted: i64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedSyncReport {
    pub total_sources: usize,
    pub synced_ok: usize,
    pub skipped_unchanged: usize,
    pub items_upserted: i64,
    pub sources: Vec<FeedSyncItemReport>,
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

pub fn maybe_gunzip(bytes: &[u8]) -> Result<Vec<u8>, String> {
    if bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b {
        let mut decoder = GzDecoder::new(bytes);
        let mut out = Vec::with_capacity(bytes.len() * 3);
        decoder
            .read_to_end(&mut out)
            .map_err(|e| format!("Falha ao descomprimir gzip do feed: {e}"))?;
        Ok(out)
    } else {
        Ok(bytes.to_vec())
    }
}

fn decode_xml_entities(s: &str) -> String {
    let trimmed = s
        .trim()
        .strip_prefix("<![CDATA[")
        .and_then(|r| r.strip_suffix("]]>"))
        .unwrap_or(s.trim());

    trimmed
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .trim()
        .to_string()
}

fn extract_xml_tag_any(block: &str, tags: &[&str]) -> Option<String> {
    for tag in tags {
        let open = format!("<{tag}");
        let close = format!("</{tag}>");
        let mut search_from = 0_usize;
        while let Some(rel) = block[search_from..].find(&open) {
            let abs = search_from + rel;
            let after_name = abs + open.len();
            let Some(next_ch) = block[after_name..].chars().next() else {
                break;
            };
            if !matches!(next_ch, '>' | ' ' | '\t' | '\r' | '\n') {
                search_from = after_name;
                continue;
            }
            let Some(gt_rel) = block[after_name..].find('>') else {
                break;
            };
            let content_start = after_name + gt_rel + 1;
            if let Some(end_rel) = block[content_start..].find(&close) {
                let raw = &block[content_start..content_start + end_rel];
                let decoded = decode_xml_entities(raw);
                if !decoded.is_empty() {
                    return Some(decoded);
                }
            }
            break;
        }
    }
    None
}

fn parse_price_cents(raw: &str) -> Option<i64> {
    let mut cleaned = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_digit() || matches!(ch, '.' | ',') {
            cleaned.push(ch);
        }
    }
    if cleaned.is_empty() {
        return None;
    }
    let normalized = if cleaned.contains(',') && cleaned.contains('.') {
        let last_comma = cleaned.rfind(',').unwrap();
        let last_dot = cleaned.rfind('.').unwrap();
        if last_comma > last_dot {
            cleaned.replace('.', "").replace(',', ".")
        } else {
            cleaned.replace(',', "")
        }
    } else if cleaned.contains(',') {
        cleaned.replace(',', ".")
    } else {
        cleaned
    };

    let val = normalized.parse::<f64>().ok()?;
    if !val.is_finite() || val <= 0.0 || val > 50000.0 {
        return None;
    }
    Some((val * 100.0).round() as i64)
}

fn is_available_text(avail: Option<&str>) -> bool {
    let Some(a) = avail else { return true };
    let low = a.trim().to_lowercase();
    if low.is_empty() {
        return true;
    }
    !(low.contains("out of stock")
        || low.contains("out_of_stock")
        || low.contains("indispon")
        || low == "0"
        || low == "false"
        || low == "no")
}

pub fn parse_google_shopping_xml(
    store_id: &str,
    xml: &str,
    now_iso: &str,
) -> Vec<ProductUpsertInput> {
    let item_tag = if xml.contains("<item") { "item" } else { "entry" };
    let open_tok = format!("<{item_tag}");
    let close_tok = format!("</{item_tag}>");

    let mut out = Vec::new();
    let mut cursor = 0_usize;

    while let Some(rel_start) = xml[cursor..].find(&open_tok) {
        let abs_start = cursor + rel_start;
        let after = abs_start + open_tok.len();
        let next_ok = xml[after..]
            .chars()
            .next()
            .map(|c| matches!(c, '>' | ' ' | '\t' | '\r' | '\n'))
            .unwrap_or(false);
        if !next_ok {
            cursor = after;
            continue;
        }
        let Some(rel_end) = xml[abs_start..].find(&close_tok) else {
            break;
        };
        let block = &xml[abs_start..abs_start + rel_end + close_tok.len()];
        cursor = abs_start + rel_end + close_tok.len();

        let avail = extract_xml_tag_any(block, &["g:availability", "availability"]);
        if !is_available_text(avail.as_deref()) {
            continue;
        }

        let Some(raw_name) = extract_xml_tag_any(block, &["g:title", "title", "name"]) else {
            continue;
        };
        let regular_price = extract_xml_tag_any(block, &["g:price", "price"])
            .as_deref()
            .and_then(parse_price_cents);
        let sale_price = extract_xml_tag_any(block, &["g:sale_price", "sale_price"])
            .as_deref()
            .and_then(parse_price_cents);

        let Some(price_cents) = sale_price.or(regular_price) else {
            continue;
        };

        let ean = extract_xml_tag_any(block, &["g:gtin", "gtin", "g:ean", "ean"])
            .as_deref()
            .and_then(|e| validate_ean(Some(e)));

        let ext_id = extract_xml_tag_any(block, &["g:id", "id"])
            .or_else(|| ean.clone())
            .unwrap_or_else(|| format!("feed-{}", sha256_hex(raw_name.as_bytes())[..12].to_string()));

        let pack = extract_pack_info(&raw_name);
        let per_base = compute_price_per_base_unit(price_cents, pack);

        out.push(ProductUpsertInput {
            store_id: store_id.to_string(),
            external_id: ext_id,
            ean,
            normalized_name: normalize_text(&raw_name),
            raw_name,
            brand: extract_xml_tag_any(block, &["g:brand", "brand"]),
            category: extract_xml_tag_any(
                block,
                &["g:product_type", "g:google_product_category", "category"],
            ),
            pack_qty: pack.map(|p| p.qty),
            pack_unit: pack.map(|p| p.unit.as_str().to_string()),
            price_cents,
            list_price_cents: regular_price.or(Some(price_cents)),
            price_per_base_unit: per_base.map(|u| u.value),
            base_unit_label: per_base.map(|u| u.label.to_string()),
            available: true,
            image_url: extract_xml_tag_any(block, &["g:image_link", "image_link"]),
            product_url: extract_xml_tag_any(block, &["g:link", "link"]),
            source: "affiliate_feed".to_string(),
            updated_at: now_iso.to_string(),
        });
    }

    out
}

fn split_csv_line(line: &str, delim: char) -> Vec<String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '"' {
            if in_quotes && chars.peek() == Some(&'"') {
                cur.push('"');
                chars.next();
            } else {
                in_quotes = !in_quotes;
            }
        } else if ch == delim && !in_quotes {
            fields.push(cur.trim().to_string());
            cur.clear();
        } else {
            cur.push(ch);
        }
    }
    fields.push(cur.trim().to_string());
    fields
}

fn detect_csv_delimiter(header: &str) -> char {
    let semi = header.matches(';').count();
    let comma = header.matches(',').count();
    let tab = header.matches('\t').count();
    if tab >= semi && tab >= comma && tab > 0 {
        '\t'
    } else if semi >= comma && semi > 0 {
        ';'
    } else {
        ','
    }
}

pub fn parse_affiliate_csv(
    store_id: &str,
    csv_text: &str,
    now_iso: &str,
) -> Vec<ProductUpsertInput> {
    let cleaned = csv_text.strip_prefix('\u{feff}').unwrap_or(csv_text);
    let mut lines = cleaned.lines().filter(|l| !l.trim().is_empty());
    let Some(header_line) = lines.next() else {
        return Vec::new();
    };
    let delim = detect_csv_delimiter(header_line);
    let headers: Vec<String> = split_csv_line(header_line, delim)
        .into_iter()
        .map(|h| h.trim().to_lowercase())
        .collect();

    let idx_map: HashMap<String, usize> = headers
        .iter()
        .enumerate()
        .map(|(i, h)| (h.clone(), i))
        .collect();

    let pick = |row: &[String], names: &[&str]| -> Option<String> {
        for n in names {
            if let Some(&idx) = idx_map.get(*n) {
                if let Some(val) = row.get(idx) {
                    let t = val.trim();
                    if !t.is_empty() {
                        return Some(t.to_string());
                    }
                }
            }
        }
        None
    };

    let mut out = Vec::new();
    for line in lines {
        let cols = split_csv_line(line, delim);
        if cols.is_empty() {
            continue;
        }
        let avail = pick(&cols, &["in_stock", "availability", "stock_status", "disponivel", "em_estoque", "estoque"]);
        if !is_available_text(avail.as_deref()) {
            continue;
        }
        let Some(raw_name) = pick(&cols, &["product_name", "title", "name", "g:title", "nome", "produto", "titulo"]) else {
            continue;
        };

        let regular_price = pick(&cols, &["rrp_price", "price", "store_price", "g:price", "preco_de", "preco", "valor"])
            .as_deref()
            .and_then(parse_price_cents);
        let sale_price = pick(&cols, &["search_price", "sale_price", "g:sale_price", "preco_por", "preco_promocional", "preco_oferta"])
            .as_deref()
            .and_then(parse_price_cents);
        let Some(price_cents) = sale_price.or(regular_price) else {
            continue;
        };

        let ean = pick(&cols, &["ean", "gtin", "barcode", "g:gtin", "codigo_barras", "cod_barras"])
            .as_deref()
            .and_then(|e| validate_ean(Some(e)));

        let ext_id = pick(&cols, &["aw_product_id", "merchant_product_id", "id", "sku", "g:id", "codigo", "product_id"])
            .or_else(|| ean.clone())
            .unwrap_or_else(|| format!("csv-{}", sha256_hex(raw_name.as_bytes())[..12].to_string()));

        let pack = extract_pack_info(&raw_name);
        let per_base = compute_price_per_base_unit(price_cents, pack);

        out.push(ProductUpsertInput {
            store_id: store_id.to_string(),
            external_id: ext_id,
            ean,
            normalized_name: normalize_text(&raw_name),
            raw_name,
            brand: pick(&cols, &["brand_name", "brand", "g:brand", "marca"]),
            category: pick(&cols, &["category_name", "merchant_category", "category", "g:product_type", "categoria", "departamento"]),
            pack_qty: pack.map(|p| p.qty),
            pack_unit: pack.map(|p| p.unit.as_str().to_string()),
            price_cents,
            list_price_cents: regular_price.or(Some(price_cents)),
            price_per_base_unit: per_base.map(|u| u.value),
            base_unit_label: per_base.map(|u| u.label.to_string()),
            available: true,
            image_url: pick(&cols, &["merchant_image_url", "aw_image_url", "image_link", "g:image_link", "imagem", "url_imagem"]),
            product_url: pick(&cols, &["aw_deep_link", "merchant_deep_link", "link", "url", "g:link", "link_afiliado", "url_produto", "deeplink"]),
            source: "affiliate_feed".to_string(),
            updated_at: now_iso.to_string(),
        });
    }

    out
}

fn read_file_url(url: &str) -> Result<Vec<u8>, String> {
    let raw_path = url.strip_prefix("file://").unwrap_or(url);
    let trimmed = if cfg!(windows) && raw_path.starts_with('/') && raw_path.chars().nth(2) == Some(':') {
        &raw_path[1..]
    } else {
        raw_path
    };
    let path = PathBuf::from(trimmed);
    fs::read(&path).map_err(|e| format!("Falha ao ler {}: {e}", path.display()))
}

async fn sync_single_feed(
    client: &reqwest::Client,
    db: Arc<Mutex<Connection>>,
    feed: FeedSourceRow,
) -> FeedSyncItemReport {
    let now_iso = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

    let (bytes, new_etag): (Vec<u8>, Option<String>) = if feed.feed_url.starts_with("file://") {
        match read_file_url(&feed.feed_url) {
            Ok(b) => (b, None),
            Err(e) => {
                let db_c = db.clone();
                let id_c = feed.id.clone();
                let err_c = e.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    let conn = db_c.lock().unwrap();
                    let _ = update_feed_sync_status(&conn, &id_c, None, None, &now_iso, 0, Some(&err_c));
                })
                .await;
                return FeedSyncItemReport {
                    id: feed.id,
                    city_id: feed.city_id,
                    store_id: feed.store_id,
                    store_name: feed.store_name,
                    status: "error",
                    items_upserted: 0,
                    error: Some(e),
                };
            }
        }
    } else {
        let mut req = client
            .get(&feed.feed_url)
            .header(USER_AGENT, "CestaFacilBot/1.0 (+affiliate-feed)");
        if let Some(ref etag) = feed.last_etag {
            req = req.header(IF_NONE_MATCH, etag);
        }
        match req.send().await {
            Ok(resp) => {
                if resp.status() == StatusCode::NOT_MODIFIED {
                    let db_c = db.clone();
                    let id_c = feed.id.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        let conn = db_c.lock().unwrap();
                        let _ = update_feed_sync_status(&conn, &id_c, None, None, &now_iso, 0, None);
                    })
                    .await;
                    return FeedSyncItemReport {
                        id: feed.id,
                        city_id: feed.city_id,
                        store_id: feed.store_id,
                        store_name: feed.store_name,
                        status: "unchanged_304",
                        items_upserted: 0,
                        error: None,
                    };
                }
                if !resp.status().is_success() {
                    let err = format!("HTTP {}", resp.status().as_u16());
                    let db_c = db.clone();
                    let id_c = feed.id.clone();
                    let err_c = err.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        let conn = db_c.lock().unwrap();
                        let _ = update_feed_sync_status(&conn, &id_c, None, None, &now_iso, 0, Some(&err_c));
                    })
                    .await;
                    return FeedSyncItemReport {
                        id: feed.id,
                        city_id: feed.city_id,
                        store_id: feed.store_id,
                        store_name: feed.store_name,
                        status: "error",
                        items_upserted: 0,
                        error: Some(err),
                    };
                }
                let etag_hdr = resp
                    .headers()
                    .get(ETAG)
                    .and_then(|v| v.to_str().ok())
                    .map(ToString::to_string);
                match resp.bytes().await {
                    Ok(b) => (b.to_vec(), etag_hdr),
                    Err(e) => {
                        let err = e.to_string();
                        return FeedSyncItemReport {
                            id: feed.id,
                            city_id: feed.city_id,
                            store_id: feed.store_id,
                            store_name: feed.store_name,
                            status: "error",
                            items_upserted: 0,
                            error: Some(err),
                        };
                    }
                }
            }
            Err(e) => {
                let err = e.to_string();
                return FeedSyncItemReport {
                    id: feed.id,
                    city_id: feed.city_id,
                    store_id: feed.store_id,
                    store_name: feed.store_name,
                    status: "error",
                    items_upserted: 0,
                    error: Some(err),
                };
            }
        }
    };

    let hash = sha256_hex(&bytes);
    if feed.last_hash.as_deref() == Some(hash.as_str()) {
        let db_c = db.clone();
        let id_c = feed.id.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let conn = db_c.lock().unwrap();
            let _ = update_feed_sync_status(
                &conn,
                &id_c,
                new_etag.as_deref(),
                Some(&hash),
                &now_iso,
                0,
                None,
            );
        })
        .await;
        return FeedSyncItemReport {
            id: feed.id,
            city_id: feed.city_id,
            store_id: feed.store_id,
            store_name: feed.store_name,
            status: "unchanged_hash",
            items_upserted: 0,
            error: None,
        };
    }

    let plain_bytes = match maybe_gunzip(&bytes) {
        Ok(b) => b,
        Err(err) => {
            let db_c = db.clone();
            let id_c = feed.id.clone();
            let err_c = err.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let conn = db_c.lock().unwrap();
                let _ = update_feed_sync_status(&conn, &id_c, None, None, &now_iso, 0, Some(&err_c));
            })
            .await;
            return FeedSyncItemReport {
                id: feed.id,
                city_id: feed.city_id,
                store_id: feed.store_id,
                store_name: feed.store_name,
                status: "error",
                items_upserted: 0,
                error: Some(err),
            };
        }
    };

    let text = String::from_utf8_lossy(&plain_bytes).to_string();
    let is_xml = feed.format == "google_xml"
        || (feed.format == "auto" && text.trim_start().starts_with('<'));
    let parsed = if is_xml {
        parse_google_shopping_xml(&feed.store_id, &text, &now_iso)
    } else {
        parse_affiliate_csv(&feed.store_id, &text, &now_iso)
    };

    let db_c = db.clone();
    let feed_c = feed.clone();
    let db_res = tokio::task::spawn_blocking(move || {
        let mut conn = db_c.lock().expect("db lock poisoned");
        let city_meta = find_city(&feed_c.city_id);
        let city_label = city_meta.map(|c| c.name).unwrap_or(&feed_c.city_id);
        let postal = city_meta.map(|c| c.default_postal_code).unwrap_or("00000000");

        conn.execute(
            "INSERT OR IGNORE INTO stores (id, city_id, name, city, postal_code, region_id, last_crawled_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 'affiliate-feed', ?6)",
            params![
                feed_c.store_id,
                feed_c.city_id,
                feed_c.store_name,
                city_label,
                postal,
                now_iso
            ],
        )?;
        conn.execute(
            "UPDATE stores SET last_crawled_at = ?1 WHERE id = ?2",
            params![now_iso, feed_c.store_id],
        )?;

        let (upserted, _) = upsert_products_batch(&mut conn, &parsed)?;
        update_feed_sync_status(
            &conn,
            &feed_c.id,
            new_etag.as_deref(),
            Some(&hash),
            &now_iso,
            upserted,
            None,
        )?;
        Ok::<i64, rusqlite::Error>(upserted)
    })
    .await;

    match db_res {
        Ok(Ok(count)) => FeedSyncItemReport {
            id: feed.id,
            city_id: feed.city_id,
            store_id: feed.store_id,
            store_name: feed.store_name,
            status: "synced",
            items_upserted: count,
            error: None,
        },
        Ok(Err(e)) => FeedSyncItemReport {
            id: feed.id,
            city_id: feed.city_id,
            store_id: feed.store_id,
            store_name: feed.store_name,
            status: "error",
            items_upserted: 0,
            error: Some(e.to_string()),
        },
        Err(e) => FeedSyncItemReport {
            id: feed.id,
            city_id: feed.city_id,
            store_id: feed.store_id,
            store_name: feed.store_name,
            status: "error",
            items_upserted: 0,
            error: Some(e.to_string()),
        },
    }
}

pub async fn sync_all_feeds(
    db: Arc<Mutex<Connection>>,
    city_id: Option<&str>,
) -> Result<FeedSyncReport, String> {
    let city_owned = city_id.map(ToString::to_string);
    let feeds = {
        let db_c = db.clone();
        tokio::task::spawn_blocking(move || {
            let conn = db_c.lock().expect("db lock poisoned");
            list_feed_sources(&conn, city_owned.as_deref())
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?
    };

    let enabled: Vec<FeedSourceRow> = feeds.into_iter().filter(|f| f.enabled).collect();
    let total_sources = enabled.len();
    let client = build_http_client().map_err(|e| e.to_string())?;

    let mut reports = Vec::with_capacity(total_sources);
    for feed in enabled {
        reports.push(sync_single_feed(&client, db.clone(), feed).await);
    }

    let synced_ok = reports.iter().filter(|r| r.status == "synced").count();
    let skipped_unchanged = reports
        .iter()
        .filter(|r| r.status == "unchanged_304" || r.status == "unchanged_hash")
        .count();
    let items_upserted: i64 = reports.iter().map(|r| r.items_upserted).sum();

    Ok(FeedSyncReport {
        total_sources,
        synced_ok,
        skipped_unchanged,
        items_upserted,
        sources: reports,
    })
}
