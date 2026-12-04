use crate::db::{get_active_sponsored_coupons, log_search_events, SearchEventInput, SponsoredCoupon};
use crate::normalizer::{
    extract_pack_info, has_excluded_trap, normalize_text, similar_phrase_queries, token_synonyms,
    tokenize_for_search, PackInfo, PackUnit,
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
pub struct CompareItemSpec {
    pub raw: String,
    pub query: String,
    pub fallback_query: Option<String>,
    pub display_label: Option<String>,
    pub quantity: i64,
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
pub struct StoreOfferAlternative {
    pub raw_name: String,
    pub brand: Option<String>,
    pub ean: Option<String>,
    pub unit_price_cents: i64,
    pub line_total_cents: i64,
    pub price_per_base_unit: Option<f64>,
    pub base_unit_label: Option<String>,
    pub product_url: Option<String>,
    pub match_kind: String,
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
    #[serde(default)]
    pub is_equivalent_fallback: bool,
    pub match_kind: String,
    #[serde(default)]
    pub alternatives: Vec<StoreOfferAlternative>,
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
    pub exact_count: usize,
    pub similar_count: usize,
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

fn is_noise_or_packaging_token(tok: &str) -> bool {
    matches!(
        tok,
        "kg"
            | "kilo"
            | "kilos"
            | "quilo"
            | "quilos"
            | "g"
            | "gr"
            | "grama"
            | "gramas"
            | "ml"
            | "l"
            | "lt"
            | "litro"
            | "litros"
            | "un"
            | "unid"
            | "unidade"
            | "unidades"
            | "rolo"
            | "rolos"
            | "duzia"
            | "duzias"
            | "folha"
            | "folhas"
            | "pacote"
            | "pct"
            | "caixa"
            | "cx"
            | "bandeja"
            | "bdj"
            | "garrafa"
            | "lata"
            | "pet"
            | "sache"
            | "pote"
            | "frasco"
            | "vidro"
            | "fardo"
            | "pack"
            | "squeeze"
            | "tp"
            | "uht"
            | "tipo1"
            | "tipo2"
            | "leve"
            | "pague"
    )
}

fn is_optional_modifier(tok: &str) -> bool {
    matches!(
        tok,
        "branco"
            | "branca"
            | "carioca"
            | "refinado"
            | "cristal"
            | "espaguete"
            | "prata"
            | "nanica"
            | "caturra"
            | "extraforte"
            | "tradicional"
            | "torrado"
            | "moido"
            | "fatiado"
            | "ralado"
            | "comum"
            | "especial"
            | "premium"
            | "selecionado"
            | "longa"
            | "vida"
            | "soja"
            | "inteiro"
            | "resfriado"
            | "congelado"
            | "integral"
            | "desnatado"
            | "semidesnatado"
    )
}

fn is_two_word_core_head(tok: &str) -> bool {
    matches!(
        tok,
        "papel"
            | "agua"
            | "molho"
            | "extrato"
            | "creme"
            | "oleo"
            | "azeite"
            | "sabao"
            | "pao"
            | "peito"
            | "file"
            | "carne"
            | "queijo"
            | "leite"
            | "farinha"
            | "succo"
            | "suco"
    )
}

fn build_search_tokens(query: &str) -> (Vec<String>, Vec<String>) {
    let raw_tokens = tokenize_for_search(query);
    let all_tokens: Vec<String> = raw_tokens.into_iter().filter(|t| !is_stopword(t)).collect();
    let text_tokens: Vec<String> = all_tokens
        .iter()
        .filter(|t| !t.chars().all(|c| c.is_ascii_digit()) && !is_noise_or_packaging_token(t))
        .cloned()
        .collect();
    (text_tokens, all_tokens)
}

fn token_fts_clause(tok: &str) -> String {
    let syns = token_synonyms(tok);
    if syns.is_empty() {
        format!("\"{}\"*", tok.replace('"', ""))
    } else {
        let inner = syns
            .iter()
            .map(|s| format!("\"{}\"*", s.replace('"', "")))
            .collect::<Vec<_>>()
            .join(" OR ");
        format!("({inner})")
    }
}

fn token_matches_product(tok: &str, prod_words: &HashSet<String>, prod_norm: &str) -> bool {
    if prod_words.contains(tok) || prod_norm.contains(tok) {
        return true;
    }
    token_synonyms(tok)
        .iter()
        .any(|syn| prod_words.contains(*syn) || prod_norm.contains(syn))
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
         LIMIT 2500",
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
        .map(|t| token_fts_clause(t))
        .collect::<Vec<_>>()
        .join(" AND ");
    let mut rows = run_fts_query(conn, city_id, &fts_and)?;

    if rows.len() < 4 && primary.len() > 1 {
        let fts_or = primary
            .iter()
            .map(|t| token_fts_clause(t))
            .collect::<Vec<_>>()
            .join(" OR ");
        rows = run_fts_query(conn, city_id, &fts_or)?;
    }

    Ok(rows)
}

fn score_candidate(
    parsed: &ParsedBasketLine,
    text_tokens: &[String],
    row: &ProductCandidateRow,
    extra_trap_norm: Option<&str>,
    require_first_token: bool,
) -> f64 {
    let prod_norm = &row.normalized_name;
    let cat_raw = row.category.as_deref().unwrap_or("");

    if has_excluded_trap(&parsed.normalized_query, prod_norm, cat_raw) {
        return -1000.0;
    }
    if let Some(trap_q) = extra_trap_norm {
        if has_excluded_trap(trap_q, prod_norm, cat_raw) {
            return -1000.0;
        }
    }

    let prod_words: HashSet<String> = tokenize_for_search(prod_norm).into_iter().collect();
    if require_first_token {
        if let Some(first) = text_tokens.first() {
            if !token_matches_product(first, &prod_words, prod_norm) {
                return -1000.0;
            }
        }
    }

    let mut matched_list: Vec<&str> = Vec::new();
    for tok in text_tokens {
        if token_matches_product(tok, &prod_words, prod_norm) {
            matched_list.push(tok.as_str());
        }
    }

    let matched_tokens = matched_list.len();
    if matched_tokens == 0 {
        return -1000.0;
    }
    if text_tokens.len() >= 2
        && matched_tokens == 1
        && (is_optional_modifier(matched_list[0])
            || matches!(
                matched_list[0],
                "po" | "liquido" | "barra" | "pasta" | "creme" | "agua" | "papel" | "saco"
            ))
    {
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
    is_fallback: bool,
    match_kind: &str,
) -> HashMap<String, Option<MatchedOffer>> {
    let mut result = HashMap::new();

    for store_id in store_ids {
        let store_all: Vec<&(ProductCandidateRow, f64)> = scored
            .iter()
            .filter(|(r, _)| {
                &r.store_id == store_id
                    && pinned_ean.map(|e| r.ean.as_deref() == Some(e)).unwrap_or(true)
            })
            .collect();

        let store_max = store_all.iter().map(|(_, s)| *s).fold(f64::NEG_INFINITY, f64::max);
        let mut candidates: Vec<&(ProductCandidateRow, f64)> = store_all
            .into_iter()
            .filter(|(_, s)| *s >= store_max - 35.0)
            .collect();

        candidates.sort_by(|a, b| {
            let bucket_a = (a.1 / 25.0).floor() as i64;
            let bucket_b = (b.1 / 25.0).floor() as i64;
            bucket_b
                .cmp(&bucket_a)
                .then_with(|| a.0.price_cents.cmp(&b.0.price_cents))
                .then_with(|| b.1.total_cmp(&a.1))
        });

        let offer = candidates.first().map(|(row, score)| {
            let mut alts = Vec::new();
            let mut seen_norm = HashSet::new();
            seen_norm.insert(row.normalized_name.clone());
            for (alt_row, _) in candidates.iter().skip(1) {
                if alts.len() >= 4 {
                    break;
                }
                if !seen_norm.insert(alt_row.normalized_name.clone()) {
                    continue;
                }
                alts.push(StoreOfferAlternative {
                    raw_name: alt_row.raw_name.clone(),
                    brand: alt_row.brand.clone(),
                    ean: alt_row.ean.clone(),
                    unit_price_cents: alt_row.price_cents,
                    line_total_cents: alt_row.price_cents * quantity,
                    price_per_base_unit: alt_row.price_per_base_unit,
                    base_unit_label: alt_row.base_unit_label.clone(),
                    product_url: alt_row.product_url.clone(),
                    match_kind: match_kind.to_string(),
                });
            }

            MatchedOffer {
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
                is_equivalent_fallback: is_fallback,
                match_kind: match_kind.to_string(),
                alternatives: alts,
            }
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

fn build_relaxed_fallback_queries(seed_query: &str, desired_pack: Option<PackInfo>) -> Vec<String> {
    let (tokens, _) = build_search_tokens(seed_query);
    if tokens.is_empty() {
        return Vec::new();
    }

    let mut out = Vec::new();
    let seed_norm = normalize_text(seed_query);
    let pack_suffix = desired_pack.map(|p| match p.unit {
        PackUnit::G if p.qty >= 1000.0 && (p.qty % 1000.0).abs() < 1.0 => {
            format!(" {}kg", (p.qty / 1000.0).round() as i64)
        }
        PackUnit::G => format!(" {}g", p.qty.round() as i64),
        PackUnit::Ml if p.qty >= 1000.0 && (p.qty % 1000.0).abs() < 1.0 => {
            format!(" {}L", (p.qty / 1000.0).round() as i64)
        }
        PackUnit::Ml => format!(" {}ml", p.qty.round() as i64),
        PackUnit::Un => String::new(),
    }).unwrap_or_default();

    // Tentativa 1: remover adjetivos/variedades opcionais (ex: "arroz branco 5kg" -> "arroz 5kg")
    let stripped: Vec<&str> = tokens
        .iter()
        .map(String::as_str)
        .filter(|t| !is_optional_modifier(t))
        .collect();
    if !stripped.is_empty() && stripped.len() < tokens.len() {
        let cand = format!("{}{}", stripped.join(" "), pack_suffix).trim().to_string();
        if normalize_text(&cand) != seed_norm {
            out.push(cand);
        }
    }

    // Tentativa 2: nucleo principal (1 ou 2 palavras essenciais, sem marca ou adjetivos)
    let core_len = if tokens.len() >= 2 && is_two_word_core_head(&tokens[0]) {
        2
    } else {
        1
    };
    if tokens.len() > core_len {
        let core_only = tokens[..core_len].join(" ");
        let with_pack = if !pack_suffix.is_empty() {
            format!("{core_only}{pack_suffix}")
        } else {
            core_only.clone()
        };
        if normalize_text(&with_pack) != seed_norm
            && !out.iter().any(|x| normalize_text(x) == normalize_text(&with_pack))
        {
            out.push(with_pack);
        }
        if !pack_suffix.is_empty()
            && !out.iter().any(|x| normalize_text(x) == normalize_text(&core_only))
        {
            out.push(core_only);
        }
    }

    // Se core_len == 2 incluiu uma marca (ex: "leite parmalat"), garantir fallback para substantivo principal ("leite 1L")
    if core_len > 1 && tokens.len() >= 2 {
        let single_head = &tokens[0];
        let single_with_pack = if !pack_suffix.is_empty() {
            format!("{single_head}{pack_suffix}")
        } else {
            single_head.clone()
        };
        if normalize_text(&single_with_pack) != seed_norm
            && !out.iter().any(|x| normalize_text(x) == normalize_text(&single_with_pack))
        {
            out.push(single_with_pack);
        }
        if !pack_suffix.is_empty()
            && !out.iter().any(|x| normalize_text(x) == normalize_text(single_head))
        {
            out.push(single_head.clone());
        }
    }

    out
}

fn score_and_pick_stage(
    conn: &Connection,
    city_id: &str,
    parsed_stage: &ParsedBasketLine,
    target_stores: &[String],
    store_name_map: &HashMap<String, String>,
    quantity: i64,
    extra_trap_norm: Option<&str>,
    require_first_token: bool,
    is_fallback: bool,
    match_kind: &str,
) -> rusqlite::Result<HashMap<String, Option<MatchedOffer>>> {
    let (text_tokens, _) = build_search_tokens(&parsed_stage.query);
    if text_tokens.is_empty() {
        return Ok(HashMap::new());
    }
    let raw_candidates = query_candidates(conn, city_id, parsed_stage)?;
    let scored: Vec<(ProductCandidateRow, f64)> = raw_candidates
        .into_iter()
        .map(|row| {
            let sc = score_candidate(
                parsed_stage,
                &text_tokens,
                &row,
                extra_trap_norm,
                require_first_token,
            );
            (row, sc)
        })
        .filter(|(_, sc)| *sc > 0.0)
        .collect();

    Ok(pick_best_per_store(
        &scored,
        target_stores,
        store_name_map,
        quantity,
        None,
        is_fallback,
        match_kind,
    ))
}

#[allow(clippy::too_many_arguments)]
fn fill_similar_offers_for_missing(
    conn: &Connection,
    city_id: &str,
    spec: &CompareItemSpec,
    parsed: &ParsedBasketLine,
    offers: &mut HashMap<String, Option<MatchedOffer>>,
    store_ids: &[String],
    store_name_map: &HashMap<String, String>,
    stage2_match_kind: &str,
) -> rusqlite::Result<()> {
    let mut missing_stores: Vec<String> = store_ids
        .iter()
        .filter(|sid| offers.get(*sid).and_then(|o| o.as_ref()).is_none())
        .cloned()
        .collect();

    if missing_stores.is_empty() {
        return Ok(());
    }

    // Stage 2a: fallback explicito enviado pelo assistente / categoria
    if let Some(fb_raw) = spec.fallback_query.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(mut fb_parsed) = parse_basket_line(fb_raw) {
            if fb_parsed.desired_pack.is_none() {
                fb_parsed.desired_pack = parsed.desired_pack;
            }
            if fb_parsed.normalized_query != parsed.normalized_query {
                let fb_offers = score_and_pick_stage(
                    conn,
                    city_id,
                    &fb_parsed,
                    &missing_stores,
                    store_name_map,
                    parsed.quantity,
                    Some(&parsed.normalized_query),
                    false,
                    true,
                    stage2_match_kind,
                )?;
                for (sid, opt) in fb_offers {
                    if opt.is_some() {
                        offers.insert(sid, opt);
                    }
                }
                missing_stores.retain(|sid| offers.get(sid).and_then(|o| o.as_ref()).is_none());
            }
        }
    }

    // Stage 2b: relaxamento progressivo (tira adjetivos como "branco"/"prata"/"rolos" ou foca no nucleo)
    if !missing_stores.is_empty() {
        let seed = spec
            .fallback_query
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&parsed.query);
        let relaxed_list = build_relaxed_fallback_queries(seed, parsed.desired_pack);
        for rq in relaxed_list {
            if missing_stores.is_empty() {
                break;
            }
            if let Some(mut rq_parsed) = parse_basket_line(&rq) {
                if rq_parsed.desired_pack.is_none() {
                    rq_parsed.desired_pack = parsed.desired_pack;
                }
                let rq_offers = score_and_pick_stage(
                    conn,
                    city_id,
                    &rq_parsed,
                    &missing_stores,
                    store_name_map,
                    parsed.quantity,
                    Some(&parsed.normalized_query),
                    true,
                    true,
                    stage2_match_kind,
                )?;
                for (sid, opt) in rq_offers {
                    if opt.is_some() {
                        offers.insert(sid, opt);
                    }
                }
                missing_stores.retain(|sid| offers.get(sid).and_then(|o| o.as_ref()).is_none());
            }
        }
    }

    // Stage 3: sinonimos/familias parecidas PT-BR (ex: "sabao em po" -> "lava roupas em po", "creme dental" -> "pasta de dente")
    if !missing_stores.is_empty() {
        let mut sim_queries = similar_phrase_queries(&parsed.normalized_query);
        if let Some(fb_raw) = spec.fallback_query.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            for sq in similar_phrase_queries(&normalize_text(fb_raw)) {
                if !sim_queries.contains(&sq) {
                    sim_queries.push(sq);
                }
            }
        }
        for sq in sim_queries {
            if missing_stores.is_empty() {
                break;
            }
            if let Some(mut sq_parsed) = parse_basket_line(sq) {
                if sq_parsed.desired_pack.is_none() {
                    sq_parsed.desired_pack = parsed.desired_pack;
                }
                let sq_offers = score_and_pick_stage(
                    conn,
                    city_id,
                    &sq_parsed,
                    &missing_stores,
                    store_name_map,
                    parsed.quantity,
                    None,
                    false,
                    true,
                    "similar",
                )?;
                for (sid, opt) in sq_offers {
                    if opt.is_some() {
                        offers.insert(sid, opt);
                    }
                }
                missing_stores.retain(|sid| offers.get(sid).and_then(|o| o.as_ref()).is_none());
            }
        }
    }

    Ok(())
}

pub fn compare_basket(
    conn: &mut Connection,
    city_id: &str,
    raw_lines: &[String],
    mode: CompareMode,
    transport_cost_cents: i64,
    log_telemetry: bool,
) -> rusqlite::Result<BasketComparisonResult> {
    let specs: Vec<CompareItemSpec> = raw_lines
        .iter()
        .filter_map(|l| parse_basket_line(l))
        .map(|p| CompareItemSpec {
            raw: p.raw,
            query: p.query,
            fallback_query: None,
            display_label: None,
            quantity: p.quantity,
        })
        .collect();
    compare_basket_specs(conn, city_id, &specs, mode, transport_cost_cents, log_telemetry)
}

pub fn compare_basket_specs(
    conn: &mut Connection,
    city_id: &str,
    specs: &[CompareItemSpec],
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

    struct ResolvedSpec<'a> {
        spec: &'a CompareItemSpec,
        parsed: ParsedBasketLine,
    }
    let parsed_specs: Vec<ResolvedSpec<'_>> = specs
        .iter()
        .filter_map(|spec| {
            let mut p = parse_basket_line(&spec.query)?;
            p.raw = if spec.raw.trim().is_empty() {
                spec.query.clone()
            } else {
                spec.raw.clone()
            };
            if spec.quantity > 0 {
                p.quantity = spec.quantity;
            }
            Some(ResolvedSpec { spec, parsed: p })
        })
        .collect();

    let mut items = Vec::with_capacity(parsed_specs.len());
    let mut telemetry = Vec::with_capacity(parsed_specs.len());

    for ResolvedSpec { spec, parsed } in parsed_specs {
        let (text_tokens, _) = build_search_tokens(&parsed.query);
        let raw_candidates = query_candidates(conn, city_id, &parsed)?;

        let scored: Vec<(ProductCandidateRow, f64)> = raw_candidates
            .into_iter()
            .map(|row| {
                let sc = score_candidate(&parsed, &text_tokens, &row, None, false);
                (row, sc)
            })
            .filter(|(_, sc)| *sc > 0.0)
            .collect();

        let (pinned_ean, offers_by_store) = if mode == CompareMode::MesmoEan {
            let max_score = scored.iter().map(|(_, s)| *s).fold(0.0_f64, f64::max);
            let filtered_scored: Vec<(ProductCandidateRow, f64)> = scored
                .iter()
                .filter(|(_, s)| *s >= max_score - 50.0)
                .cloned()
                .collect();
            let pinned = choose_shared_ean(&filtered_scored);
            let mut offers = pick_best_per_store(
                &filtered_scored,
                &store_ids,
                &store_name_map,
                parsed.quantity,
                pinned.as_deref(),
                false,
                "exact",
            );

            // Para lojas sem o EAN exato, preenche primeiro com outra marca da mesma busca (parecido) e depois fallbacks
            let still_missing: Vec<String> = store_ids
                .iter()
                .filter(|sid| offers.get(*sid).and_then(|o| o.as_ref()).is_none())
                .cloned()
                .collect();
            if !still_missing.is_empty() {
                let stage1_similar = pick_best_per_store(
                    &scored,
                    &still_missing,
                    &store_name_map,
                    parsed.quantity,
                    None,
                    true,
                    "similar",
                );
                for (sid, opt) in stage1_similar {
                    if opt.is_some() {
                        offers.insert(sid, opt);
                    }
                }
            }
            fill_similar_offers_for_missing(
                conn,
                city_id,
                spec,
                &parsed,
                &mut offers,
                &store_ids,
                &store_name_map,
                "similar",
            )?;

            (pinned, offers)
        } else {
            let mut offers = pick_best_per_store(
                &scored,
                &store_ids,
                &store_name_map,
                parsed.quantity,
                None,
                false,
                "exact",
            );

            fill_similar_offers_for_missing(
                conn,
                city_id,
                spec,
                &parsed,
                &mut offers,
                &store_ids,
                &store_name_map,
                "equivalent",
            )?;

            (None, offers)
        };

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

        let display_q = spec
            .display_label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&parsed.query)
            .to_string();

        telemetry.push(SearchEventInput {
            city_id: city_id.to_string(),
            basket_id: basket_id.clone(),
            query_text: display_q.clone(),
            normalized_query: normalize_text(&display_q),
            matched_ean: cheapest_ean,
            best_price_cents: cheapest_line_total_cents,
            created_at: now_iso.clone(),
        });

        items.push(BasketItemComparison {
            raw_line: parsed.raw,
            query: display_q,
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
            let mut exact_count = 0_usize;
            let mut similar_count = 0_usize;
            let mut organic_total_cents = 0_i64;
            let mut missing_items = Vec::new();

            for item in &items {
                if let Some(Some(offer)) = item.offers_by_store.get(store_id) {
                    found_count += 1;
                    if offer.is_equivalent_fallback || offer.match_kind == "similar" {
                        similar_count += 1;
                    } else {
                        exact_count += 1;
                    }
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
                exact_count,
                similar_count,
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
            .then_with(|| b.exact_count.cmp(&a.exact_count))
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
