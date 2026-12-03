use crate::db::{upsert_products_batch, ProductUpsertInput};
use crate::normalizer::{
    compute_price_per_base_unit, extract_pack_info, normalize_text, validate_ean,
};
use crate::stores::{find_city, match_physical_store};
use chrono::Utc;
use regex::Regex;
use reqwest::header::USER_AGENT;
use reqwest::Client;
use rusqlite::{params, Connection};
use serde::Serialize;
use std::sync::OnceLock;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NfceKeyMeta {
    pub access_key: String,
    pub uf_code: String,
    pub uf: &'static str,
    pub yymm: String,
    pub cnpj: String,
    pub model: String,
}

#[derive(Debug, Clone)]
pub struct ParsedReceiptItem {
    pub raw_name: String,
    pub ean: Option<String>,
    pub quantity: f64,
    pub unit_price_cents: i64,
    pub total_price_cents: i64,
}

#[derive(Debug, Clone)]
pub struct ParsedReceipt {
    pub store_name: String,
    pub store_cnpj: Option<String>,
    pub access_key: Option<String>,
    pub uf: Option<String>,
    pub issued_at: Option<String>,
    pub total_cents: i64,
    pub items: Vec<ParsedReceiptItem>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceiptItemComparison {
    pub raw_name: String,
    pub ean: Option<String>,
    pub quantity: f64,
    pub paid_unit_cents: i64,
    pub paid_total_cents: i64,
    pub cheapest_online_cents: Option<i64>,
    pub cheapest_online_store: Option<String>,
    pub cheapest_online_name: Option<String>,
    pub diff_cents: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NfceImportResponse {
    pub status: &'static str,
    pub message: String,
    pub receipt_id: Option<String>,
    pub key_meta: Option<NfceKeyMeta>,
    pub store_name: Option<String>,
    pub published_store_id: Option<String>,
    pub published_store_name: Option<String>,
    pub published_items_count: usize,
    pub total_cents: Option<i64>,
    pub item_count: usize,
    pub potential_savings_cents: i64,
    pub items: Vec<ReceiptItemComparison>,
}

fn uf_from_ibge(code: &str) -> &'static str {
    match code {
        "41" => "PR",
        "35" => "SP",
        "42" => "SC",
        "43" => "RS",
        "33" => "RJ",
        "31" => "MG",
        "53" => "DF",
        "29" => "BA",
        "23" => "CE",
        "26" => "PE",
        "15" => "PA",
        "52" => "GO",
        _ => "BR",
    }
}

pub fn decode_nfce_qr_url(input: &str) -> Option<NfceKeyMeta> {
    static RE_44: OnceLock<Regex> = OnceLock::new();
    let re_44 = RE_44.get_or_init(|| Regex::new(r"(\d{44})").unwrap());
    let cap = re_44.captures(input)?;
    let key = cap[1].to_string();
    let uf_code = key[0..2].to_string();
    let yymm = key[2..6].to_string();
    let cnpj = key[6..20].to_string();
    let model = key[20..22].to_string();

    Some(NfceKeyMeta {
        access_key: key,
        uf: uf_from_ibge(&uf_code),
        uf_code,
        yymm,
        cnpj,
        model,
    })
}

fn extract_tag(block: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = block.find(&open)? + open.len();
    let rest = &block[start..];
    let end = rest.find(&close)?;
    Some(rest[..end].trim().to_string())
}

fn parse_money_to_cents(raw: &str) -> Option<i64> {
    let cleaned = raw.trim().replace("R$", "").replace(' ', "");
    if cleaned.is_empty() {
        return None;
    }
    let normalized = if cleaned.contains(',') && cleaned.contains('.') {
        cleaned.replace('.', "").replace(',', ".")
    } else if cleaned.contains(',') {
        cleaned.replace(',', ".")
    } else {
        cleaned
    };
    let val = normalized.parse::<f64>().ok()?;
    if !val.is_finite() || val <= 0.0 {
        return None;
    }
    Some((val * 100.0).round() as i64)
}

pub fn parse_nfce_xml(xml: &str) -> Result<ParsedReceipt, String> {
    let emit_block = xml
        .find("<emit>")
        .and_then(|s| xml[s..].find("</emit>").map(|e| &xml[s..s + e + 7]))
        .unwrap_or(xml);
    let store_name = extract_tag(emit_block, "xNome")
        .or_else(|| extract_tag(emit_block, "xFant"))
        .unwrap_or_else(|| "Mercado (XML NFC-e)".to_string());
    let store_cnpj = extract_tag(emit_block, "CNPJ");
    let issued_at = extract_tag(xml, "dhEmi");

    let access_key = decode_nfce_qr_url(xml).map(|m| m.access_key);
    let uf = access_key.as_deref().map(|k| uf_from_ibge(&k[0..2]).to_string());

    let mut items = Vec::new();
    let mut cursor = 0_usize;
    while let Some(rel_start) = xml[cursor..].find("<det") {
        let abs_start = cursor + rel_start;
        let Some(rel_end) = xml[abs_start..].find("</det>") else {
            break;
        };
        let block = &xml[abs_start..abs_start + rel_end + 6];
        cursor = abs_start + rel_end + 6;

        if let Some(raw_name) = extract_tag(block, "xProd") {
            let ean = extract_tag(block, "cEAN")
                .as_deref()
                .and_then(|e| validate_ean(Some(e)));
            let quantity = extract_tag(block, "qCom")
                .and_then(|q| q.replace(',', ".").parse::<f64>().ok())
                .filter(|q| *q > 0.0)
                .unwrap_or(1.0);
            let total_price_cents = extract_tag(block, "vProd")
                .and_then(|v| parse_money_to_cents(&v))
                .unwrap_or(0);
            let unit_price_cents = extract_tag(block, "vUnCom")
                .and_then(|v| parse_money_to_cents(&v))
                .unwrap_or_else(|| ((total_price_cents as f64) / quantity).round() as i64);

            if total_price_cents > 0 {
                items.push(ParsedReceiptItem {
                    raw_name,
                    ean,
                    quantity,
                    unit_price_cents,
                    total_price_cents,
                });
            }
        }
    }

    if items.is_empty() {
        return Err("Nenhum item <det><prod><xProd> encontrado no XML informado.".to_string());
    }

    let total_cents = extract_tag(xml, "vNF")
        .and_then(|v| parse_money_to_cents(&v))
        .unwrap_or_else(|| items.iter().map(|i| i.total_price_cents).sum());

    Ok(ParsedReceipt {
        store_name,
        store_cnpj,
        access_key,
        uf,
        issued_at,
        total_cents,
        items,
    })
}

pub fn parse_receipt_text(text: &str, fallback_store: Option<&str>) -> Result<ParsedReceipt, String> {
    static RE_PIPE: OnceLock<Regex> = OnceLock::new();
    static RE_TRAILING_PRICE: OnceLock<Regex> = OnceLock::new();
    static RE_QTY: OnceLock<Regex> = OnceLock::new();

    let re_pipe = RE_PIPE.get_or_init(|| {
        Regex::new(r"^(.+?)\s*\|\s*(\d+(?:[.,]\d+)?)\s*\|\s*(?:R\$\s*)?(\d+(?:[.,]\d{2}))$").unwrap()
    });
    let re_price = RE_TRAILING_PRICE
        .get_or_init(|| Regex::new(r"^(.+?)\s+(?:R\$\s*)?(\d{1,5}[.,]\d{2})$").unwrap());
    let re_qty = RE_QTY.get_or_init(|| Regex::new(r"^(\d+(?:[.,]\d+)?)\s*[xX]\s+(.+)$").unwrap());

    let mut store_name = fallback_store
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Mercado (Cupom Colado)")
        .to_string();
    let mut items = Vec::new();

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let low = line.to_lowercase();
        if low.starts_with("mercado:") || low.starts_with("loja:") {
            if let Some((_, val)) = line.split_once(':') {
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    store_name = trimmed.to_string();
                }
            }
            continue;
        }
        if low.contains("valor total") || low.starts_with("total ") {
            continue;
        }

        if let Some(cap) = re_pipe.captures(line) {
            let name = cap[1].trim().to_string();
            let qty = cap[2].replace(',', ".").parse::<f64>().unwrap_or(1.0).max(0.01);
            if let Some(total_cents) = parse_money_to_cents(&cap[3]) {
                let unit_cents = ((total_cents as f64) / qty).round() as i64;
                items.push(ParsedReceiptItem {
                    raw_name: name,
                    ean: None,
                    quantity: qty,
                    unit_price_cents: unit_cents,
                    total_price_cents: total_cents,
                });
            }
            continue;
        }

        if let Some(cap) = re_price.captures(line) {
            let mut name_part = cap[1].trim().to_string();
            let mut qty = 1.0_f64;
            if let Some(qcap) = re_qty.captures(&name_part) {
                qty = qcap[1].replace(',', ".").parse::<f64>().unwrap_or(1.0).max(0.01);
                name_part = qcap[2].trim().to_string();
            }
            if let Some(total_cents) = parse_money_to_cents(&cap[2]) {
                let unit_cents = ((total_cents as f64) / qty).round() as i64;
                items.push(ParsedReceiptItem {
                    raw_name: name_part,
                    ean: None,
                    quantity: qty,
                    unit_price_cents: unit_cents,
                    total_price_cents: total_cents,
                });
            }
        }
    }

    if items.is_empty() {
        return Err(
            "Nao foi possivel extrair itens do texto. Use formato 'ARROZ 5KG 29,90' ou 'ARROZ 5KG | 1 | 29,90'."
                .to_string(),
        );
    }

    let total_cents = items.iter().map(|i| i.total_price_cents).sum();
    Ok(ParsedReceipt {
        store_name,
        store_cnpj: None,
        access_key: decode_nfce_qr_url(text).map(|m| m.access_key),
        uf: None,
        issued_at: None,
        total_cents,
        items,
    })
}

pub fn has_captcha_gate(html: &str) -> bool {
    let low = html.to_lowercase();
    const MARKERS: &[&str] = &[
        "g-recaptcha",
        "hcaptcha",
        "cf-turnstile",
        "turnstile",
        "verify you are human",
        "verifique que voce e humano",
        "não sou um robô",
        "nao sou um robo",
        "cf-challenge",
    ];
    MARKERS.iter().any(|m| low.contains(m))
}

fn strip_html_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn try_parse_sefaz_html(html: &str, key_meta: Option<&NfceKeyMeta>) -> Option<ParsedReceipt> {
    static RE_TIT: OnceLock<Regex> = OnceLock::new();
    static RE_QTD: OnceLock<Regex> = OnceLock::new();
    static RE_VAL: OnceLock<Regex> = OnceLock::new();
    static RE_STORE: OnceLock<Regex> = OnceLock::new();

    let re_store = RE_STORE
        .get_or_init(|| Regex::new(r#"(?is)class="txtTopo"[^>]*>(.*?)</div>"#).unwrap());
    let re_tit =
        RE_TIT.get_or_init(|| Regex::new(r#"(?is)class="txtTit"[^>]*>(.*?)</span>"#).unwrap());
    let re_qtd = RE_QTD.get_or_init(|| {
        Regex::new(r#"(?is)class="Rqtd"[^>]*>.*?(\d+(?:[.,]\d+)?)"#).unwrap()
    });
    let re_val = RE_VAL.get_or_init(|| {
        Regex::new(r#"(?is)class="valor"[^>]*>\s*(\d+(?:[.,]\d{2}))"#).unwrap()
    });

    let titles: Vec<String> = re_tit
        .captures_iter(html)
        .map(|c| strip_html_tags(&c[1]))
        .filter(|s| !s.is_empty())
        .collect();
    let values: Vec<i64> = re_val
        .captures_iter(html)
        .filter_map(|c| parse_money_to_cents(&c[1]))
        .collect();

    if titles.is_empty() || values.is_empty() {
        return None;
    }

    let qtys: Vec<f64> = re_qtd
        .captures_iter(html)
        .filter_map(|c| c[1].replace(',', ".").parse::<f64>().ok())
        .collect();

    let mut items = Vec::new();
    for (idx, title) in titles.into_iter().enumerate() {
        let Some(&total_cents) = values.get(idx) else {
            break;
        };
        let qty = qtys.get(idx).copied().unwrap_or(1.0).max(0.01);
        let unit_cents = ((total_cents as f64) / qty).round() as i64;
        items.push(ParsedReceiptItem {
            raw_name: title,
            ean: None,
            quantity: qty,
            unit_price_cents: unit_cents,
            total_price_cents: total_cents,
        });
    }

    if items.is_empty() {
        return None;
    }

    let store_name = re_store
        .captures(html)
        .map(|c| strip_html_tags(&c[1]))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Mercado (Portal SEFAZ)".to_string());
    let total_cents = items.iter().map(|i| i.total_price_cents).sum();

    Some(ParsedReceipt {
        store_name,
        store_cnpj: key_meta.map(|k| k.cnpj.clone()),
        access_key: key_meta.map(|k| k.access_key.clone()),
        uf: key_meta.map(|k| k.uf.to_string()),
        issued_at: None,
        total_cents,
        items,
    })
}

pub enum FetchUrlOutcome {
    Parsed(ParsedReceipt),
    CaptchaOrBlocked {
        key_meta: Option<NfceKeyMeta>,
        reason: String,
    },
    Unparsed {
        key_meta: Option<NfceKeyMeta>,
        reason: String,
    },
}

pub async fn fetch_public_nfce_url(client: &Client, url: &str) -> FetchUrlOutcome {
    let key_meta = decode_nfce_qr_url(url);
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return FetchUrlOutcome::Unparsed {
            key_meta,
            reason: "URL invalida para consulta publica.".to_string(),
        };
    }

    let resp = client
        .get(url)
        .header(
            USER_AGENT,
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36",
        )
        .send()
        .await;

    let Ok(resp) = resp else {
        return FetchUrlOutcome::Unparsed {
            key_meta,
            reason: "Falha ao conectar no portal da nota.".to_string(),
        };
    };

    if matches!(resp.status().as_u16(), 403 | 429) {
        return FetchUrlOutcome::CaptchaOrBlocked {
            key_meta,
            reason: format!(
                "Portal retornou HTTP {}. Por seguranca, cole o XML ou o texto dos itens do cupom.",
                resp.status().as_u16()
            ),
        };
    }

    let html = resp.text().await.unwrap_or_default();
    if has_captcha_gate(&html) {
        return FetchUrlOutcome::CaptchaOrBlocked {
            key_meta,
            reason: "Portal protegido por CAPTCHA/anti-bot. Nao tentamos contornar CAPTCHAs; abra no navegador ou cole o XML/texto dos itens abaixo."
                .to_string(),
        };
    }

    if let Some(parsed) = try_parse_sefaz_html(&html, key_meta.as_ref()) {
        return FetchUrlOutcome::Parsed(parsed);
    }

    FetchUrlOutcome::Unparsed {
        key_meta,
        reason: "Layout do portal nao reconhecido automaticamente; cole o XML ou os itens em texto."
            .to_string(),
    }
}

pub fn import_receipt_into_db(
    conn: &mut Connection,
    city_id: &str,
    parsed: ParsedReceipt,
    source: &str,
) -> rusqlite::Result<NfceImportResponse> {
    let receipt_id = Uuid::new_v4().to_string();
    let now_iso = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

    let key_meta = parsed
        .access_key
        .as_deref()
        .and_then(decode_nfce_qr_url);

    let mut comparisons = Vec::with_capacity(parsed.items.len());
    let mut potential_savings_cents = 0_i64;

    {
        let mut by_ean_stmt = conn.prepare(
            "SELECT p.price_cents, s.name, p.raw_name
             FROM products p
             JOIN stores s ON s.id = p.store_id
             WHERE s.city_id = ?1 AND p.ean = ?2 AND p.available = 1 AND p.price_cents > 0
             ORDER BY p.price_cents ASC
             LIMIT 1",
        )?;

        let mut by_fts_stmt = conn.prepare(
            "SELECT p.price_cents, s.name, p.raw_name
             FROM products_fts f
             JOIN products p ON p.id = f.rowid
             JOIN stores s ON s.id = p.store_id
             WHERE products_fts MATCH ?1 AND s.city_id = ?2 AND p.available = 1 AND p.price_cents > 0
             ORDER BY p.price_cents ASC
             LIMIT 1",
        )?;

        for item in &parsed.items {
            let mut match_row: Option<(i64, String, String)> = None;
            if let Some(ref ean) = item.ean {
                match_row = by_ean_stmt
                    .query_row(params![city_id, ean], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                    .ok();
            }

            if match_row.is_none() {
                let norm = normalize_text(&item.raw_name);
                let tokens: Vec<String> = norm
                    .split_whitespace()
                    .filter(|t| t.len() >= 3)
                    .take(3)
                    .map(|t| format!("\"{}\"*", t.replace('"', "")))
                    .collect();
                if !tokens.is_empty() {
                    let match_expr = tokens.join(" AND ");
                    match_row = by_fts_stmt
                        .query_row(params![match_expr, city_id], |r| {
                            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                        })
                        .ok();
                }
            }

            let (cheapest_cents, cheapest_store, cheapest_name, diff_cents) =
                if let Some((c_cents, s_name, p_name)) = match_row {
                    let expected_total = (c_cents as f64 * item.quantity).round() as i64;
                    let diff = item.total_price_cents - expected_total;
                    if diff > 0 {
                        potential_savings_cents += diff;
                    }
                    (Some(c_cents), Some(s_name), Some(p_name), Some(diff))
                } else {
                    (None, None, None, None)
                };

            comparisons.push(ReceiptItemComparison {
                raw_name: item.raw_name.clone(),
                ean: item.ean.clone(),
                quantity: item.quantity,
                paid_unit_cents: item.unit_price_cents,
                paid_total_cents: item.total_price_cents,
                cheapest_online_cents: cheapest_cents,
                cheapest_online_store: cheapest_store,
                cheapest_online_name: cheapest_name,
                diff_cents,
            });
        }
    }

    let tx = conn.transaction()?;
    tx.execute(
        "INSERT OR REPLACE INTO user_receipts (
           id, city_id, store_name, store_cnpj, access_key, uf, total_cents, item_count, issued_at, source, created_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            receipt_id,
            city_id,
            parsed.store_name,
            parsed.store_cnpj,
            parsed.access_key,
            parsed.uf,
            parsed.total_cents,
            parsed.items.len() as i64,
            parsed.issued_at,
            source,
            now_iso
        ],
    )?;

    {
        let mut item_stmt = tx.prepare(
            "INSERT INTO user_receipt_items (
               receipt_id, raw_name, normalized_name, ean, quantity, unit_price_cents, total_price_cents
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        for item in &parsed.items {
            item_stmt.execute(params![
                receipt_id,
                item.raw_name,
                normalize_text(&item.raw_name),
                item.ean,
                item.quantity,
                item.unit_price_cents,
                item.total_price_cents
            ])?;
        }
    }
    tx.commit()?;

    // Publica os itens do cupom na base comparativa da cidade (crowdsourced NFC-e)
    let (pub_store_id, pub_store_name) = match_physical_store(city_id, &parsed.store_name);
    let city_meta = find_city(city_id);
    let city_label = city_meta.map(|c| c.name).unwrap_or(city_id);
    let postal_code = city_meta.map(|c| c.default_postal_code).unwrap_or("00000000");

    conn.execute(
        "INSERT OR IGNORE INTO stores (id, city_id, name, city, postal_code, region_id, last_crawled_at)
         VALUES (?1, ?2, ?3, ?4, ?5, 'nfce-crowdsourced', ?6)",
        params![
            pub_store_id,
            city_id,
            pub_store_name,
            city_label,
            postal_code,
            now_iso
        ],
    )?;
    conn.execute(
        "UPDATE stores SET last_crawled_at = ?1 WHERE id = ?2",
        params![now_iso, pub_store_id],
    )?;

    let mut to_publish: Vec<ProductUpsertInput> = Vec::with_capacity(parsed.items.len());
    for item in &parsed.items {
        let norm_name = normalize_text(&item.raw_name);
        if norm_name.is_empty() || item.unit_price_cents <= 0 {
            continue;
        }
        let ext_id = if let Some(ref ean) = item.ean {
            format!("nfce-{ean}")
        } else {
            let slug: String = norm_name
                .split_whitespace()
                .collect::<Vec<_>>()
                .join("-");
            format!("nfce-{slug}")
        };
        let pack = extract_pack_info(&item.raw_name);
        let per_base = compute_price_per_base_unit(item.unit_price_cents, pack);

        to_publish.push(ProductUpsertInput {
            store_id: pub_store_id.clone(),
            external_id: ext_id,
            ean: item.ean.clone(),
            raw_name: item.raw_name.clone(),
            normalized_name: norm_name,
            brand: None,
            category: Some("NFC-e Crowdsourced".to_string()),
            pack_qty: pack.map(|p| p.qty),
            pack_unit: pack.map(|p| p.unit.as_str().to_string()),
            price_cents: item.unit_price_cents,
            list_price_cents: Some(item.unit_price_cents),
            price_per_base_unit: per_base.map(|u| u.value),
            base_unit_label: per_base.map(|u| u.label.to_string()),
            available: true,
            image_url: None,
            product_url: None,
            source: "nfce_crowdsourced".to_string(),
            updated_at: now_iso.clone(),
        });
    }

    let (published_items_count, _) = upsert_products_batch(conn, &to_publish)?;

    Ok(NfceImportResponse {
        status: "imported",
        message: format!(
            "Cupom de {} importado ({} itens) e publicado no comparador como {}!",
            parsed.store_name,
            comparisons.len(),
            pub_store_name
        ),
        receipt_id: Some(receipt_id),
        key_meta,
        store_name: Some(parsed.store_name),
        published_store_id: Some(pub_store_id),
        published_store_name: Some(pub_store_name),
        published_items_count: published_items_count as usize,
        total_cents: Some(parsed.total_cents),
        item_count: comparisons.len(),
        potential_savings_cents,
        items: comparisons,
    })
}
