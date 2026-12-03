use crate::db::{get_active_sponsored_coupons, log_search_events, SearchEventInput, SponsoredCoupon};
use crate::normalizer::{
    extract_pack_info, has_excluded_trap, normalize_text, tokenize_for_search, PackInfo, PackUnit,
};
use chrono::Utc;
use regex::Regex;
use rusqlite::{params, Connection};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum CompareMode {
    #[serde(rename = "equivalente")]
    Equivalente,
    #[serde(rename = "mesmo_ean")]
    MesmoEan,
}

#[derive(Debug, Clone)]
pub struct ParsedBasketLine {
    pub raw: String,
    pub quantity: i64,
    pub query: String,
    pub normalized_query: String,
    pub desired_pack: Option<PackInfo>,
}

#[derive(Debug, Clone)]
struct ProductCandidateRow {
    store_id: String,
    ean: Option<String>,
    raw_name: String,
    normalized_name: String,
    brand: Option<String>,
    category: Option<String>,
    pack_qty: Option<f64>,
    pack_unit: Option<PackUnit>,
    price_cents: i64,
    price_per_base_unit: Option<f64>,
    base_unit_label: Option<String>,
    product_url: Option<String>,
    updated_at: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchedOffer {
    pub store_id: String,
    pub store_name: String,
    pub raw_name: String,
    pub brand: Option<String>,
    pub ean: Option<String>,
    pub unit_price_cents: i64,
    pub line_total_cents: i64,
    pub price_per_base_unit: Option<f64>,
    pub base_unit_label: Option<String>,
    pub product_url: Option<String>,
    pub updated_at: String,
    pub score: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BasketItemComparison {
    pub raw_line: String,
    pub query: String,
    pub quantity: i64,
    pub mode_used: CompareMode,
    pub pinned_ean: Option<String>,
    pub offers_by_store: HashMap<String, Option<MatchedOffer>>,
    pub cheapest_store_id: Option<String>,
    pub cheapest_line_total_cents: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SponsoredCouponSummary {
    pub title: String,
    pub discount_cents: i64,
    pub min_basket_cents: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreBasketRanking {
    pub store_id: String,
    pub store_name: String,
    pub found_count: usize,
    pub total_items: usize,
    pub coverage_pct: i64,
    pub missing_items: Vec<String>,
    pub organic_total_cents: i64,
    pub sponsored_coupon: Option<SponsoredCouponSummary>,
    pub effective_total_cents: i64,
    pub savings_vs_worst_organic_cents: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SplitAssignment {
    pub query: String,
    pub quantity: i64,
    pub chosen_store_id: String,
    pub chosen_store_name: String,
    pub line_total_cents: i64,
    pub product_name: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TwoStoreSplitRecommendation {
    pub recommended: bool,
    #[serde(rename = "storeAId")]
    pub store_a_id: String,
    #[serde(rename = "storeAName")]
    pub store_a_name: String,
    #[serde(rename = "storeBId")]
    pub store_b_id: String,
    #[serde(rename = "storeBName")]
    pub store_b_name: String,
    #[serde(rename = "itemsFromA")]
    pub items_from_a: usize,
    #[serde(rename = "itemsFromB")]
    pub items_from_b: usize,
    pub found_count: usize,
    pub total_items: usize,
    pub goods_total_cents: i64,
    pub transport_cost_cents: i64,
    pub total_with_transport_cents: i64,
    pub net_savings_vs_best_single_cents: i64,
    pub assignments: Vec<SplitAssignment>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BasketComparisonResult {
    pub city_id: String,
    pub basket_id: String,
    pub mode: CompareMode,
    pub transport_cost_cents: i64,
    pub total_items: usize,
    pub items: Vec<BasketItemComparison>,
    pub ranking: Vec<StoreBasketRanking>,
    pub best_single_store: Option<StoreBasketRanking>,
    pub split_recommendation: Option<TwoStoreSplitRecommendation>,
}

fn is_stopword(tok: &str) -> bool {
    matches!(
        tok,
        "de" | "da" | "do" | "das" | "dos" | "com" | "sem" | "para" | "em" | "na" | "no" | "e" | "ou" | "a" | "o" | "tipo"
    )
}

fn clean_whatsapp_prefix(line: &str) -> String {
    static RE_BULLET: OnceLock<Regex> = OnceLock::new();
    let re = RE_BULLET.get_or_init(|| {
        Regex::new(r"^(?:\[[ xX]?\]\s*|[-•*✅☑️🛒☐☑]+\s*|\d{1,2}[.)]\s+)+").unwrap()
    });
    let stripped_bullets = re.replace(line.trim(), "");
    stripped_bullets
        .chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace() || matches!(c, '.' | ',' | '/' | '-' | '*'))
        .collect::<String>()
        .trim()
        .to_string()
}

pub fn parse_basket_line(raw_line: &str) -> Option<ParsedBasketLine> {
    static RE_MULT: OnceLock<Regex> = OnceLock::new();
    static RE_NUM: OnceLock<Regex> = OnceLock::new();

    let raw_trimmed = raw_line.trim();
    if raw_trimmed.is_empty() || raw_trimmed.starts_with('#') {
        return None;
    }

    let cleaned = clean_whatsapp_prefix(raw_trimmed);
    if cleaned.is_empty() {
        return None;
    }

    let mut quantity = 1_i64;
    let mut query = cleaned.clone();

    let re_mult = RE_MULT.get_or_init(|| Regex::new(r"^(\d{1,2})\s*[xX*]\s+(.+)$").unwrap());
    let re_num = RE_NUM.get_or_init(|| Regex::new(r"^(\d{1,2})\s+([a-zA-ZÀ-ÿ].+)$").unwrap());

    if let Some(cap) = re_mult.captures(&cleaned) {
        quantity = cap[1].parse::<i64>().unwrap_or(1).max(1);
        query = cap[2].trim().to_string();
    } else if let Some(cap) = re_num.captures(&cleaned) {
        if let Ok(maybe_qty) = cap[1].parse::<i64>() {
            if (1..=30).contains(&maybe_qty) {
                quantity = maybe_qty;
                query = cap[2].trim().to_string();
            }
        }
    }

    let normalized_query = normalize_text(&query);
    if normalized_query.is_empty() {
        return None;
    }

    Some(ParsedBasketLine {
        raw: raw_trimmed.to_string(),
        quantity,
        desired_pack: extract_pack_info(&query),
        query,
        normalized_query,
    })
}

fn build_search_tokens(query: &str) -> (Vec<String>, Vec<String>) {
    let raw_tokens = tokenize_for_search(query);
    let all_tokens: Vec<String> = raw_tokens.into_iter().filter(|t| !is_stopword(t)).collect();
    let text_tokens: Vec<String> = all_tokens
        .iter()
        .filter(|t| !t.chars().all(|c| c.is_ascii_digit()) && !matches!(t.as_str(), "kg" | "g" | "ml" | "l" | "lt" | "un"))
        .cloned()
        .collect();
    (text_tokens, all_tokens)
}

fn run_fts_query(
    conn: &Connection,
    city_id: &str,
    match_expr: &str,
) -> rusqlite::Result<Vec<ProductCandidateRow>> {
    let mut stmt = conn.prepare(
        "SELECT
           p.store_id, p.ean, p.raw_name, p.normalized_name, p.brand, p.category,
           p.pack_qty, p.pack_unit, p.price_cents, p.price_per_base_unit,
           p.base_unit_label, p.product_url, p.updated_at
         FROM products_fts f
         JOIN products p ON p.id = f.rowid
         JOIN stores s ON s.id = p.store_id
         WHERE products_fts MATCH ?1 AND s.city_id = ?2 AND p.available = 1 AND p.price_cents > 0
         LIMIT 350",
    )?;
    let rows = stmt.query_map(params![match_expr, city_id], |r| {
        let pack_unit_str: Option<String> = r.get(7)?;
        Ok(ProductCandidateRow {
            store_id: r.get(0)?,
            ean: r.get(1)?,
            raw_name: r.get(2)?,
            normalized_name: r.get(3)?,
            brand: r.get(4)?,
            category: r.get(5)?,
            pack_qty: r.get(6)?,
            pack_unit: pack_unit_str.as_deref().and_then(PackUnit::from_str),
            price_cents: r.get(8)?,
            price_per_base_unit: r.get(9)?,
            base_unit_label: r.get(10)?,
            product_url: r.get(11)?,
            updated_at: r.get(12)?,
        })
    })?;
    rows.collect()
}

fn query_candidates(
    conn: &Connection,
    city_id: &str,
    parsed: &ParsedBasketLine,
) -> rusqlite::Result<Vec<ProductCandidateRow>> {
    let (text_tokens, all_tokens) = build_search_tokens(&parsed.query);
    let primary = if text_tokens.is_empty() { &all_tokens } else { &text_tokens };
    if primary.is_empty() {
        return Ok(Vec::new());
    }

    let fts_and = primary
        .iter()
        .map(|t| format!("\"{}\"*", t.replace('"', "")))
        .collect::<Vec<_>>()
        .join(" AND ");
    let mut rows = run_fts_query(conn, city_id, &fts_and)?;

    if rows.len() < 4 && primary.len() > 1 {
        let fts_or = primary
            .iter()
            .map(|t| format!("\"{}\"*", t.replace('"', "")))
            .collect::<Vec<_>>()
            .join(" OR ");
        rows = run_fts_query(conn, city_id, &fts_or)?;
    }

    Ok(rows)
}

fn score_candidate(parsed: &ParsedBasketLine, text_tokens: &[String], row: &ProductCandidateRow) -> f64 {
    let prod_norm = &row.normalized_name;
    let cat_norm = row.category.as_deref().map(normalize_text).unwrap_or_default();

    if has_excluded_trap(&parsed.normalized_query, prod_norm, &cat_norm) {
        return -1000.0;
    }

    let prod_words: HashSet<String> = tokenize_for_search(prod_norm).into_iter().collect();
    let mut matched_tokens = 0_usize;
    for tok in text_tokens {
        if prod_words.contains(tok) || prod_norm.contains(tok.as_str()) {
            matched_tokens += 1;
        }
    }

    if matched_tokens == 0 {
        return -1000.0;
    }
    let coverage_ratio = matched_tokens as f64 / (text_tokens.len().max(1) as f64);
    if text_tokens.len() >= 2 && coverage_ratio < 0.5 {
        return -1000.0;
    }

    let mut score = coverage_ratio * 100.0;

    if let Some(desired) = parsed.desired_pack {
        if let (Some(pq), Some(pu)) = (row.pack_qty, row.pack_unit) {
            if pu == desired.unit {
                let ratio = pq.min(desired.qty) / pq.max(desired.qty);
                if ratio >= 0.95 {
                    score += 65.0;
                } else if ratio >= 0.7 {
                    score += 25.0;
                } else {
                    score -= 45.0 * (1.0 - ratio);
                }
            } else {
                score -= 20.0;
            }
        } else {
            score -= 20.0;
        }
    }

    if let Some(first) = text_tokens.first() {
        if prod_norm.starts_with(first.as_str()) {
            score += 12.0;
        }
    }

    score
}

fn pick_best_per_store(
    scored: &[(ProductCandidateRow, f64)],
    store_ids: &[String],
    store_name_map: &HashMap<String, String>,
    quantity: i64,
    pinned_ean: Option<&str>,
) -> HashMap<String, Option<MatchedOffer>> {
    let mut result = HashMap::new();

    for store_id in store_ids {
        let mut candidates: Vec<&(ProductCandidateRow, f64)> = scored
            .iter()
            .filter(|(r, _)| &r.store_id == store_id && pinned_ean.map(|e| r.ean.as_deref() == Some(e)).unwrap_or(true))
            .collect();

        candidates.sort_by(|a, b| {
            let bucket_a = (a.1 / 25.0).floor() as i64;
            let bucket_b = (b.1 / 25.0).floor() as i64;
            bucket_b
                .cmp(&bucket_a)
                .then_with(|| a.0.price_cents.cmp(&b.0.price_cents))
                .then_with(|| b.1.total_cmp(&a.1))
        });

        let offer = candidates.first().map(|(row, score)| MatchedOffer {
            store_id: store_id.clone(),
            store_name: store_name_map.get(store_id).cloned().unwrap_or_else(|| store_id.clone()),
            raw_name: row.raw_name.clone(),
            brand: row.brand.clone(),
            ean: row.ean.clone(),
            unit_price_cents: row.price_cents,
            line_total_cents: row.price_cents * quantity,
            price_per_base_unit: row.price_per_base_unit,
            base_unit_label: row.base_unit_label.clone(),
            product_url: row.product_url.clone(),
            updated_at: row.updated_at.clone(),
            score: (*score * 10.0).round() / 10.0,
        });

        result.insert(store_id.clone(), offer);
    }

    result
}

fn choose_shared_ean(scored: &[(ProductCandidateRow, f64)]) -> Option<String> {
    struct EanStat {
        stores: HashSet<String>,
        best_score: f64,
        min_price: i64,
    }
    let mut map: HashMap<String, EanStat> = HashMap::new();

    for (row, score) in scored {
        let Some(ref ean) = row.ean else { continue };
        let entry = map.entry(ean.clone()).or_insert_with(|| EanStat {
            stores: HashSet::new(),
            best_score: *score,
            min_price: row.price_cents,
        });
        entry.stores.insert(row.store_id.clone());
        entry.best_score = entry.best_score.max(*score);
        entry.min_price = entry.min_price.min(row.price_cents);
    }

    let mut shared: Vec<(String, EanStat)> = map
        .into_iter()
        .filter(|(_, st)| st.stores.len() >= 2)
        .collect();

    shared.sort_by(|a, b| {
        b.1.stores
            .len()
            .cmp(&a.1.stores.len())
            .then_with(|| ((b.1.best_score / 20.0).floor() as i64).cmp(&((a.1.best_score / 20.0).floor() as i64)))
            .then_with(|| a.1.min_price.cmp(&b.1.min_price))
    });

    shared.into_iter().next().map(|(ean, _)| ean)
}

pub fn compare_basket(
    conn: &mut Connection,
    city_id: &str,
    raw_lines: &[String],
    mode: CompareMode,
    transport_cost_cents: i64,
    log_telemetry: bool,
) -> rusqlite::Result<BasketComparisonResult> {
    let basket_id = Uuid::new_v4().to_string();
    let now_iso = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

    let stores: Vec<(String, String)> = {
        let mut stmt = conn.prepare("SELECT id, name FROM stores WHERE city_id = ?1 ORDER BY name ASC")?;
        let rows = stmt
            .query_map(params![city_id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows
    };
    let store_ids: Vec<String> = stores.iter().map(|(id, _)| id.clone()).collect();
    let store_name_map: HashMap<String, String> = stores.into_iter().collect();
    let coupons = get_active_sponsored_coupons(conn, city_id)?;

    let parsed_lines: Vec<ParsedBasketLine> = raw_lines
        .iter()
        .filter_map(|l| parse_basket_line(l))
        .collect();

    let mut items = Vec::with_capacity(parsed_lines.len());
    let mut telemetry = Vec::with_capacity(parsed_lines.len());

    for parsed in parsed_lines {
        let (text_tokens, _) = build_search_tokens(&parsed.query);
        let raw_candidates = query_candidates(conn, city_id, &parsed)?;

        let scored: Vec<(ProductCandidateRow, f64)> = raw_candidates
            .into_iter()
            .map(|row| {
                let sc = score_candidate(&parsed, &text_tokens, &row);
                (row, sc)
            })
            .filter(|(_, sc)| *sc > 0.0)
            .collect();

        let max_score = scored.iter().map(|(_, s)| *s).fold(0.0_f64, f64::max);
        let filtered_scored: Vec<(ProductCandidateRow, f64)> = scored
            .into_iter()
            .filter(|(_, s)| *s >= max_score - 50.0)
            .collect();

        let pinned_ean = if mode == CompareMode::MesmoEan {
            choose_shared_ean(&filtered_scored)
        } else {
            None
        };

        let offers_by_store = pick_best_per_store(
            &filtered_scored,
            &store_ids,
            &store_name_map,
            parsed.quantity,
            pinned_ean.as_deref(),
        );

        let mut cheapest_store_id: Option<String> = None;
        let mut cheapest_line_total_cents: Option<i64> = None;
        let mut cheapest_ean = pinned_ean.clone();

        for store_id in &store_ids {
            if let Some(Some(offer)) = offers_by_store.get(store_id) {
                if cheapest_line_total_cents
                    .map(|c| offer.line_total_cents < c)
                    .unwrap_or(true)
                {
                    cheapest_line_total_cents = Some(offer.line_total_cents);
                    cheapest_store_id = Some(store_id.clone());
                    if offer.ean.is_some() {
                        cheapest_ean = offer.ean.clone();
                    }
                }
            }
        }

        telemetry.push(SearchEventInput {
            city_id: city_id.to_string(),
            basket_id: basket_id.clone(),
            query_text: parsed.query.clone(),
            normalized_query: parsed.normalized_query.clone(),
            matched_ean: cheapest_ean,
            best_price_cents: cheapest_line_total_cents,
            created_at: now_iso.clone(),
        });

        items.push(BasketItemComparison {
            raw_line: parsed.raw,
            query: parsed.query,
            quantity: parsed.quantity,
            mode_used: mode,
            pinned_ean,
            offers_by_store,
            cheapest_store_id,
            cheapest_line_total_cents,
        });
    }

    if log_telemetry && !telemetry.is_empty() {
        log_search_events(conn, &telemetry)?;
    }

    let total_items = items.len();
    let mut coupons_by_store: HashMap<String, Vec<SponsoredCoupon>> = HashMap::new();
    for c in coupons {
        coupons_by_store.entry(c.store_id.clone()).or_default().push(c);
    }

    let mut ranking: Vec<StoreBasketRanking> = store_ids
        .iter()
        .map(|store_id| {
            let mut found_count = 0_usize;
            let mut organic_total_cents = 0_i64;
            let mut missing_items = Vec::new();

            for item in &items {
                if let Some(Some(offer)) = item.offers_by_store.get(store_id) {
                    found_count += 1;
                    organic_total_cents += offer.line_total_cents;
                } else {
                    missing_items.push(item.query.clone());
                }
            }

            let eligible_coupon = coupons_by_store
                .get(store_id)
                .and_then(|list| {
                    list.iter()
                        .filter(|c| organic_total_cents >= c.min_basket_cents)
                        .max_by_key(|c| c.discount_cents)
                });

            let effective_total_cents = eligible_coupon
                .map(|c| (organic_total_cents - c.discount_cents).max(0))
                .unwrap_or(organic_total_cents);

            let coverage_pct = if total_items > 0 {
                ((found_count * 100) as f64 / total_items as f64).round() as i64
            } else {
                0
            };

            StoreBasketRanking {
                store_id: store_id.clone(),
                store_name: store_name_map
                    .get(store_id)
                    .cloned()
                    .unwrap_or_else(|| store_id.clone()),
                found_count,
                total_items,
                coverage_pct,
                missing_items,
                organic_total_cents,
                sponsored_coupon: eligible_coupon.map(|c| SponsoredCouponSummary {
                    title: c.title.clone(),
                    discount_cents: c.discount_cents,
                    min_basket_cents: c.min_basket_cents,
                }),
                effective_total_cents,
                savings_vs_worst_organic_cents: 0,
            }
        })
        .collect();

    ranking.sort_by(|a, b| {
        b.found_count
            .cmp(&a.found_count)
            .then_with(|| a.effective_total_cents.cmp(&b.effective_total_cents))
    });

    let max_organic = ranking
        .iter()
        .filter(|r| r.found_count > 0)
        .map(|r| r.organic_total_cents)
        .max()
        .unwrap_or(0);

    for r in &mut ranking {
        if r.found_count > 0 && max_organic > r.organic_total_cents {
            r.savings_vs_worst_organic_cents = max_organic - r.organic_total_cents;
        }
    }

    let best_single_store = ranking.iter().find(|r| r.found_count > 0).cloned();

    let mut split_recommendation: Option<TwoStoreSplitRecommendation> = None;
    if let Some(ref best_single) = best_single_store {
        if store_ids.len() >= 2 && total_items >= 2 {
            let mut best_pair: Option<TwoStoreSplitRecommendation> = None;

            for i in 0..store_ids.len() {
                for j in (i + 1)..store_ids.len() {
                    let s_a = &store_ids[i];
                    let s_b = &store_ids[j];
                    let mut found_count = 0_usize;
                    let mut goods_total_cents = 0_i64;
                    let mut items_from_a = 0_usize;
                    let mut items_from_b = 0_usize;
                    let mut assignments = Vec::new();

                    for item in &items {
                        let o_a = item.offers_by_store.get(s_a).and_then(|o| o.as_ref());
                        let o_b = item.offers_by_store.get(s_b).and_then(|o| o.as_ref());
                        if o_a.is_none() && o_b.is_none() {
                            continue;
                        }
                        found_count += 1;
                        let pick_a = match (o_a, o_b) {
                            (Some(a), Some(b)) => a.line_total_cents <= b.line_total_cents,
                            (Some(_), None) => true,
                            (None, Some(_)) => false,
                            (None, None) => unreachable!(),
                        };
                        let chosen = if pick_a {
                            items_from_a += 1;
                            o_a.unwrap()
                        } else {
                            items_from_b += 1;
                            o_b.unwrap()
                        };
                        goods_total_cents += chosen.line_total_cents;
                        assignments.push(SplitAssignment {
                            query: item.query.clone(),
                            quantity: item.quantity,
                            chosen_store_id: chosen.store_id.clone(),
                            chosen_store_name: chosen.store_name.clone(),
                            line_total_cents: chosen.line_total_cents,
                            product_name: chosen.raw_name.clone(),
                        });
                    }

                    if items_from_a == 0 || items_from_b == 0 || found_count < best_single.found_count {
                        continue;
                    }

                    let total_with_transport_cents = goods_total_cents + transport_cost_cents;
                    let net_savings = best_single.organic_total_cents - total_with_transport_cents;

                    let better = match &best_pair {
                        None => true,
                        Some(prev) => {
                            found_count > prev.found_count
                                || (found_count == prev.found_count
                                    && total_with_transport_cents < prev.total_with_transport_cents)
                        }
                    };

                    if better {
                        best_pair = Some(TwoStoreSplitRecommendation {
                            recommended: net_savings > 0,
                            store_a_id: s_a.clone(),
                            store_a_name: store_name_map.get(s_a).cloned().unwrap_or_else(|| s_a.clone()),
                            store_b_id: s_b.clone(),
                            store_b_name: store_name_map.get(s_b).cloned().unwrap_or_else(|| s_b.clone()),
                            items_from_a,
                            items_from_b,
                            found_count,
                            total_items,
                            goods_total_cents,
                            transport_cost_cents,
                            total_with_transport_cents,
                            net_savings_vs_best_single_cents: net_savings,
                            assignments,
                        });
                    }
                }
            }

            split_recommendation = best_pair;
        }
    }

    Ok(BasketComparisonResult {
        city_id: city_id.to_string(),
        basket_id,
        mode,
        transport_cost_cents,
        total_items,
        items,
        ranking,
        best_single_store,
        split_recommendation,
    })
}
