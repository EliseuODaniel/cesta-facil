use crate::collector::build_http_client;
use crate::db::{
    is_flyer_hash_processed, list_flyer_sources, record_flyer_ingestion,
    update_flyer_sync_status, upsert_products_batch, FlyerSourceRow, ProductUpsertInput,
};
use crate::feeds::sha256_hex;
use crate::nfce::has_captcha_gate;
use crate::normalizer::{
    compute_price_per_base_unit, extract_pack_info, normalize_text, validate_ean,
};
use crate::stores::find_city;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine;
use chrono::Utc;
use regex::Regex;
use reqwest::header::USER_AGENT;
use reqwest::Client;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmStatus {
    pub configured: bool,
    pub provider: Option<&'static str>,
    pub model: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FlyerExtractedItem {
    pub name: String,
    pub brand: Option<String>,
    pub ean: Option<String>,
    pub price_reais: f64,
    pub category: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct FlyerJsonEnvelope {
    items: Option<Vec<FlyerExtractedItem>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FlyerSourceSyncReport {
    pub id: String,
    pub city_id: String,
    pub store_id: String,
    pub store_name: String,
    pub status: &'static str,
    pub assets_discovered: usize,
    pub items_extracted: i64,
    pub model_used: Option<String>,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FlyerSyncReport {
    pub llm_status: LlmStatus,
    pub total_sources: usize,
    pub items_extracted: i64,
    pub sources: Vec<FlyerSourceSyncReport>,
}

pub fn current_llm_status() -> LlmStatus {
    if let Ok(prov) = std::env::var("LLM_PROVIDER") {
        let low = prov.trim().to_lowercase();
        if matches!(low.as_str(), "codex" | "codex_cli" | "codex-cli") {
            let model = std::env::var("CODEX_MODEL")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "gpt-6-luna".to_string());
            return LlmStatus {
                configured: true,
                provider: Some("codex"),
                model: Some(model),
            };
        }
    }
    if let Ok(k) = std::env::var("GEMINI_API_KEY") {
        if !k.trim().is_empty() {
            let model = std::env::var("GEMINI_MODEL")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "gemini-2.5-flash-lite".to_string());
            return LlmStatus {
                configured: true,
                provider: Some("gemini"),
                model: Some(model),
            };
        }
    }
    if let Ok(k) = std::env::var("OPENAI_API_KEY") {
        if !k.trim().is_empty() {
            let model = std::env::var("OPENAI_MODEL")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "gpt-4o-mini".to_string());
            return LlmStatus {
                configured: true,
                provider: Some("openai"),
                model: Some(model),
            };
        }
    }
    LlmStatus {
        configured: false,
        provider: None,
        model: None,
    }
}

fn infer_mime_from_url(url: &str) -> Option<&'static str> {
    let low = url.split('?').next().unwrap_or(url).to_lowercase();
    if low.ends_with(".pdf") {
        Some("application/pdf")
    } else if low.ends_with(".jpg") || low.ends_with(".jpeg") {
        Some("image/jpeg")
    } else if low.ends_with(".png") {
        Some("image/png")
    } else if low.ends_with(".webp") {
        Some("image/webp")
    } else {
        None
    }
}

fn absolutize_url(base: &str, href: &str) -> String {
    if href.starts_with("http://") || href.starts_with("https://") {
        return href.to_string();
    }
    let origin = base
        .split('/')
        .take(3)
        .collect::<Vec<_>>()
        .join("/");
    if href.starts_with('/') {
        format!("{origin}{href}")
    } else {
        format!("{}/{}", base.trim_end_matches('/'), href)
    }
}

pub fn discover_flyer_links_from_html(base_url: &str, html: &str) -> Vec<String> {
    static RE_ASSET: OnceLock<Regex> = OnceLock::new();
    let re = RE_ASSET.get_or_init(|| {
        Regex::new(r#"(?i)(?:href|src)="([^"]+\.(?:pdf|jpg|jpeg|png|webp)(?:\?[^"]*)?)""#).unwrap()
    });

    let mut found = Vec::new();
    for cap in re.captures_iter(html) {
        let raw = &cap[1];
        let low = raw.to_lowercase();
        if low.contains("logo")
            || low.contains("favicon")
            || low.contains("icon")
            || low.contains("politica")
            || low.contains("privacidade")
            || low.contains("avatar")
        {
            continue;
        }
        let is_pdf = low.contains(".pdf");
        let is_flyer_img = low.contains("encarte")
            || low.contains("tabloide")
            || low.contains("folheto")
            || low.contains("oferta")
            || low.contains("jornal");
        if is_pdf || is_flyer_img {
            let abs = absolutize_url(base_url, raw);
            if !found.contains(&abs) {
                found.push(abs);
            }
        }
    }
    found.into_iter().take(4).collect()
}

pub fn parse_llm_flyer_json(raw_text: &str) -> Result<Vec<FlyerExtractedItem>, String> {
    let trimmed = raw_text.trim();
    let cleaned = if let Some(start) = trimmed.find('{') {
        if let Some(end) = trimmed.rfind('}') {
            &trimmed[start..=end]
        } else {
            trimmed
        }
    } else {
        trimmed
    };

    if let Ok(env) = serde_json::from_str::<FlyerJsonEnvelope>(cleaned) {
        if let Some(items) = env.items {
            return Ok(items);
        }
    }
    if let Ok(arr) = serde_json::from_str::<Vec<FlyerExtractedItem>>(trimmed) {
        return Ok(arr);
    }
    Err("Resposta JSON da LLM sem campo 'items' valido.".to_string())
}

async fn call_gemini_extract(
    client: &Client,
    api_key: &str,
    model: &str,
    mime_type: &str,
    bytes: &[u8],
) -> Result<Vec<FlyerExtractedItem>, String> {
    let url = format!(
        "https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent?key={api_key}"
    );
    let b64 = BASE64_STD.encode(bytes);
    let prompt = "Extraia todos os produtos de supermercado e seus precos promocionais deste encarte brasileiro. Responda EXCLUSIVAMENTE um JSON valido no formato {\"items\":[{\"name\":\"Arroz Branco Tio Joao 5kg\",\"brand\":\"Tio Joao\",\"ean\":null,\"price_reais\":29.90,\"category\":\"Mercearia\"}]}. Ignore itens sem preco em R$ legivel.";

    let body = serde_json::json!({
        "contents": [{
            "parts": [
                { "text": prompt },
                { "inlineData": { "mimeType": mime_type, "data": b64 } }
            ]
        }],
        "generationConfig": {
            "responseMimeType": "application/json",
            "temperature": 0.0
        }
    });

    let resp = client
        .post(&url)
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Falha ao chamar Gemini: {e}"))?;

    if !resp.status().is_success() {
        let code = resp.status().as_u16();
        let err_txt = resp.text().await.unwrap_or_default();
        return Err(format!("Gemini HTTP {code}: {}", err_txt.chars().take(180).collect::<String>()));
    }

    let val: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
    let text = val["candidates"][0]["content"]["parts"][0]["text"]
        .as_str()
        .ok_or_else(|| "Gemini nao retornou texto na resposta".to_string())?;
    parse_llm_flyer_json(text)
}

async fn call_openai_extract(
    client: &Client,
    api_key: &str,
    model: &str,
    mime_type: &str,
    bytes: &[u8],
) -> Result<Vec<FlyerExtractedItem>, String> {
    if mime_type == "application/pdf" {
        return Err("OpenAI Chat Completions fallback suporta imagens; para PDF direto use GEMINI_API_KEY.".to_string());
    }
    let data_url = format!("data:{mime_type};base64,{}", BASE64_STD.encode(bytes));
    let body = serde_json::json!({
        "model": model,
        "temperature": 0.0,
        "response_format": { "type": "json_object" },
        "messages": [{
            "role": "user",
            "content": [
                { "type": "text", "text": "Extraia produtos e precos deste encarte de supermercado em JSON: {\"items\":[{\"name\":\"...\",\"brand\":\"...\",\"ean\":null,\"price_reais\":19.90,\"category\":\"Mercearia\"}]}" },
                { "type": "image_url", "image_url": { "url": data_url } }
            ]
        }]
    });

    let resp = client
        .post("https://api.openai.com/v1/chat/completions")
        .bearer_auth(api_key)
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Falha ao chamar OpenAI: {e}"))?;

    if !resp.status().is_success() {
        let code = resp.status().as_u16();
        return Err(format!("OpenAI HTTP {code}"));
    }

    let val: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
    let text = val["choices"][0]["message"]["content"]
        .as_str()
        .ok_or_else(|| "OpenAI nao retornou texto".to_string())?;
    parse_llm_flyer_json(text)
}

async fn sync_single_flyer_source(
    client: &Client,
    db: Arc<Mutex<Connection>>,
    src: FlyerSourceRow,
    llm: &LlmStatus,
) -> FlyerSourceSyncReport {
    let now_iso = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

    let mut asset_urls: Vec<String> = Vec::new();
    if infer_mime_from_url(&src.source_url).is_some() {
        asset_urls.push(src.source_url.clone());
    } else {
        match client
            .get(&src.source_url)
            .header(USER_AGENT, "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36")
            .send()
            .await
        {
            Ok(resp) => {
                if matches!(resp.status().as_u16(), 403 | 429) {
                    let msg = format!("Origem retornou HTTP {} (protegida).", resp.status().as_u16());
                    let db_c = db.clone();
                    let id_c = src.id.clone();
                    let msg_c = msg.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        let conn = db_c.lock().unwrap();
                        let _ = update_flyer_sync_status(&conn, &id_c, &now_iso, 0, Some(&msg_c));
                    })
                    .await;
                    return FlyerSourceSyncReport {
                        id: src.id,
                        city_id: src.city_id,
                        store_id: src.store_id,
                        store_name: src.store_name,
                        status: "blocked",
                        assets_discovered: 0,
                        items_extracted: 0,
                        model_used: llm.model.clone(),
                        message: Some(msg),
                    };
                }
                let ct = resp
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_lowercase();
                if ct.contains("application/pdf") || ct.starts_with("image/") {
                    asset_urls.push(src.source_url.clone());
                } else {
                    let html = resp.text().await.unwrap_or_default();
                    if has_captcha_gate(&html) {
                        let msg = "Pagina protegida por CAPTCHA/WAF; abortado com seguranca.".to_string();
                        return FlyerSourceSyncReport {
                            id: src.id,
                            city_id: src.city_id,
                            store_id: src.store_id,
                            store_name: src.store_name,
                            status: "blocked",
                            assets_discovered: 0,
                            items_extracted: 0,
                            model_used: llm.model.clone(),
                            message: Some(msg),
                        };
                    }
                    asset_urls = discover_flyer_links_from_html(&src.source_url, &html);
                }
            }
            Err(e) => {
                let msg = e.to_string();
                return FlyerSourceSyncReport {
                    id: src.id,
                    city_id: src.city_id,
                    store_id: src.store_id,
                    store_name: src.store_name,
                    status: "error",
                    assets_discovered: 0,
                    items_extracted: 0,
                    model_used: llm.model.clone(),
                    message: Some(msg),
                };
            }
        }
    }

    if asset_urls.is_empty() {
        let msg = "Nenhum PDF ou imagem de encarte encontrado nesta URL publica.".to_string();
        let db_c = db.clone();
        let id_c = src.id.clone();
        let msg_c = msg.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let conn = db_c.lock().unwrap();
            let _ = update_flyer_sync_status(&conn, &id_c, &now_iso, 0, Some(&msg_c));
        })
        .await;
        return FlyerSourceSyncReport {
            id: src.id,
            city_id: src.city_id,
            store_id: src.store_id,
            store_name: src.store_name,
            status: "no_assets",
            assets_discovered: 0,
            items_extracted: 0,
            model_used: llm.model.clone(),
            message: Some(msg),
        };
    }

    if !llm.configured {
        let msg = format!(
            "{} encarte(s) encontrado(s). Defina GEMINI_API_KEY para extracao automatica (gemini-2.5-flash-lite).",
            asset_urls.len()
        );
        let db_c = db.clone();
        let id_c = src.id.clone();
        let msg_c = msg.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let conn = db_c.lock().unwrap();
            let _ = update_flyer_sync_status(&conn, &id_c, &now_iso, 0, Some(&msg_c));
        })
        .await;
        return FlyerSourceSyncReport {
            id: src.id,
            city_id: src.city_id,
            store_id: src.store_id,
            store_name: src.store_name,
            status: "llm_key_required",
            assets_discovered: asset_urls.len(),
            items_extracted: 0,
            model_used: None,
            message: Some(msg),
        };
    }

    let mut total_items = 0_i64;
    let assets_discovered = asset_urls.len();
    for asset_url in asset_urls {
        let Ok(resp) = client
            .get(&asset_url)
            .header(USER_AGENT, "Mozilla/5.0")
            .send()
            .await
        else {
            continue;
        };
        if !resp.status().is_success() {
            continue;
        }
        let mime = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.split(';').next())
            .map(|s| s.trim().to_string())
            .or_else(|| infer_mime_from_url(&asset_url).map(ToString::to_string))
            .unwrap_or_else(|| "application/pdf".to_string());

        let Ok(bytes) = resp.bytes().await else {
            continue;
        };
        let hash = sha256_hex(&bytes);

        let already = {
            let db_c = db.clone();
            let h_c = hash.clone();
            tokio::task::spawn_blocking(move || {
                let conn = db_c.lock().unwrap();
                is_flyer_hash_processed(&conn, &h_c).unwrap_or(false)
            })
            .await
            .unwrap_or(false)
        };
        if already {
            continue;
        }

        let extracted = match llm.provider {
            Some("gemini") => {
                let key = std::env::var("GEMINI_API_KEY").unwrap_or_default();
                let model = llm.model.as_deref().unwrap_or("gemini-2.5-flash-lite");
                call_gemini_extract(client, &key, model, &mime, &bytes).await
            }
            Some("openai") => {
                let key = std::env::var("OPENAI_API_KEY").unwrap_or_default();
                let model = llm.model.as_deref().unwrap_or("gpt-4o-mini");
                call_openai_extract(client, &key, model, &mime, &bytes).await
            }
            _ => continue,
        };

        let Ok(items) = extracted else {
            continue;
        };

        let mut upserts = Vec::new();
        for it in items {
            if !it.price_reais.is_finite() || it.price_reais <= 0.0 || it.price_reais > 5000.0 {
                continue;
            }
            let raw_name = it.name.trim().to_string();
            if raw_name.is_empty() {
                continue;
            }
            let price_cents = (it.price_reais * 100.0).round() as i64;
            let ean = validate_ean(it.ean.as_deref());
            let pack = extract_pack_info(&raw_name);
            let per_base = compute_price_per_base_unit(price_cents, pack);
            let ext_id = format!("flyer-{}", &sha256_hex(raw_name.as_bytes())[..12]);

            upserts.push(ProductUpsertInput {
                store_id: src.store_id.clone(),
                external_id: ext_id,
                ean,
                normalized_name: normalize_text(&raw_name),
                raw_name,
                brand: it.brand,
                category: it.category.or_else(|| Some("Encarte IA".to_string())),
                pack_qty: pack.map(|p| p.qty),
                pack_unit: pack.map(|p| p.unit.as_str().to_string()),
                price_cents,
                list_price_cents: Some(price_cents),
                price_per_base_unit: per_base.map(|u| u.value),
                base_unit_label: per_base.map(|u| u.label.to_string()),
                available: true,
                image_url: None,
                product_url: Some(asset_url.clone()),
                source: "flyer_llm".to_string(),
                updated_at: now_iso.clone(),
            });
        }

        let db_c = db.clone();
        let src_c = src.clone();
        let hash_c = hash.clone();
        let asset_c = asset_url.clone();
        let model_c = llm.model.clone().unwrap_or_else(|| "llm".to_string());
        let now_c = now_iso.clone();

        if let Ok(Ok(count)) = tokio::task::spawn_blocking(move || {
            let mut conn = db_c.lock().expect("db lock poisoned");
            let city_meta = find_city(&src_c.city_id);
            let city_label = city_meta.map(|c| c.name).unwrap_or(&src_c.city_id);
            let postal = city_meta.map(|c| c.default_postal_code).unwrap_or("00000000");

            conn.execute(
                "INSERT OR IGNORE INTO stores (id, city_id, name, city, postal_code, region_id, last_crawled_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, 'flyer-llm', ?6)",
                params![
                    src_c.store_id,
                    src_c.city_id,
                    src_c.store_name,
                    city_label,
                    postal,
                    now_c
                ],
            )?;
            let (upserted, _) = upsert_products_batch(&mut conn, &upserts)?;
            record_flyer_ingestion(&conn, &hash_c, &src_c.id, &asset_c, &model_c, upserted, &now_c)?;
            Ok::<i64, rusqlite::Error>(upserted)
        })
        .await
        {
            total_items += count;
        }
    }

    let db_c = db.clone();
    let id_c = src.id.clone();
    let _ = tokio::task::spawn_blocking(move || {
        let conn = db_c.lock().unwrap();
        let _ = update_flyer_sync_status(&conn, &id_c, &now_iso, total_items, None);
    })
    .await;

    FlyerSourceSyncReport {
        id: src.id,
        city_id: src.city_id,
        store_id: src.store_id,
        store_name: src.store_name,
        status: "synced",
        assets_discovered,
        items_extracted: total_items,
        model_used: llm.model.clone(),
        message: None,
    }
}

pub async fn sync_all_flyers(
    db: Arc<Mutex<Connection>>,
    city_id: Option<&str>,
) -> Result<FlyerSyncReport, String> {
    let llm = current_llm_status();
    let city_owned = city_id.map(ToString::to_string);
    let sources = {
        let db_c = db.clone();
        tokio::task::spawn_blocking(move || {
            let conn = db_c.lock().expect("db lock poisoned");
            list_flyer_sources(&conn, city_owned.as_deref())
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?
    };

    let enabled: Vec<FlyerSourceRow> = sources.into_iter().filter(|s| s.enabled).collect();
    let total_sources = enabled.len();
    let client = build_http_client().map_err(|e| e.to_string())?;

    let mut reports = Vec::with_capacity(total_sources);
    for src in enabled {
        reports.push(sync_single_flyer_source(&client, db.clone(), src, &llm).await);
    }

    let items_extracted: i64 = reports.iter().map(|r| r.items_extracted).sum();
    Ok(FlyerSyncReport {
        llm_status: llm,
        total_sources,
        items_extracted,
        sources: reports,
    })
}
