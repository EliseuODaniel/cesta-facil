use crate::db::{get_global_choice_counts, list_user_preferences, UserPreferenceRow};
use crate::flyers::current_llm_status;
use crate::normalizer::{
    extract_pack_info, has_excluded_trap, normalize_text, tokenize_for_search, PackUnit,
};
use crate::optimizer::parse_basket_line;
use regex::Regex;
use reqwest::Client;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClarificationQuestion {
    pub intent_key: String,
    pub question: String,
    pub suggested_default: String,
    #[serde(default)]
    pub quick_options: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SmartProductOption {
    pub raw_name: String,
    pub brand: Option<String>,
    pub pack_label: Option<String>,
    pub ean: Option<String>,
    pub min_price_cents: i64,
    pub store_count: i64,
    pub reason_badge: String,
    pub price_diff_cents: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SmartBasketItem {
    pub intent_key: String,
    pub display_label: String,
    pub query_used: String,
    pub quantity: i64,
    pub compare_query: String,
    pub chosen: Option<SmartProductOption>,
    pub alternatives: Vec<SmartProductOption>,
    pub learned_applied: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SmartPlanResponse {
    pub city_id: String,
    pub engine: String,
    pub model: Option<String>,
    pub summary: String,
    pub learned_preferences_count: usize,
    pub items: Vec<SmartBasketItem>,
    pub clarifications: Vec<ClarificationQuestion>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmPlannedItem {
    pub intent: String,
    pub search_query: String,
    #[serde(default = "default_qty")]
    pub quantity: i64,
    pub preferred_brand: Option<String>,
    pub preferred_pack: Option<String>,
}

fn default_qty() -> i64 {
    1
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmPlanEnvelope {
    pub summary: Option<String>,
    pub items: Option<Vec<LlmPlannedItem>>,
    #[serde(default)]
    pub clarifications: Option<Vec<ClarificationQuestion>>,
}

#[derive(Debug, Clone)]
pub struct PlannedIntent {
    pub intent_key: String,
    pub display_label: String,
    pub search_query: String,
    pub quantity: i64,
    pub preferred_brand: Option<String>,
    pub preferred_pack: Option<String>,
    pub user_specified_brand_or_pack: bool,
}

struct CandidateRaw {
    ean: Option<String>,
    raw_name: String,
    normalized_name: String,
    brand: Option<String>,
    category: Option<String>,
    pack_qty: Option<f64>,
    pack_unit: Option<PackUnit>,
    price_cents: i64,
    price_per_base_unit: Option<f64>,
    store_id: String,
}

struct CandidateGroup {
    raw_name: String,
    normalized_name: String,
    brand: Option<String>,
    pack_label: Option<String>,
    pack_qty: Option<f64>,
    pack_unit: Option<PackUnit>,
    ean: Option<String>,
    min_price_cents: i64,
    price_per_base_unit: Option<f64>,
    stores: HashSet<String>,
}

fn format_pack_label(qty: f64, unit: PackUnit) -> String {
    match unit {
        PackUnit::G => {
            if qty >= 1000.0 && (qty % 1000.0).abs() < 1.0 {
                format!("{}kg", (qty / 1000.0).round() as i64)
            } else if qty >= 1000.0 {
                format!("{:.1}kg", qty / 1000.0).replace('.', ",")
            } else {
                format!("{}g", qty.round() as i64)
            }
        }
        PackUnit::Ml => {
            if qty >= 1000.0 && (qty % 1000.0).abs() < 1.0 {
                format!("{}L", (qty / 1000.0).round() as i64)
            } else if qty >= 1000.0 {
                format!("{:.1}L", qty / 1000.0).replace('.', ",")
            } else {
                format!("{}ml", qty.round() as i64)
            }
        }
        PackUnit::Un => format!("{}un", qty.round() as i64),
    }
}

pub fn canonical_intent_key(raw: &str) -> String {
    let norm = normalize_text(raw);
    let tokens = tokenize_for_search(&norm);
    let filtered: Vec<&str> = tokens
        .iter()
        .map(String::as_str)
        .filter(|t| {
            !matches!(
                *t,
                "de" | "da"
                    | "do"
                    | "das"
                    | "dos"
                    | "com"
                    | "para"
                    | "tipo"
                    | "pacote"
                    | "caixa"
                    | "lata"
                    | "pote"
                    | "frasco"
                    | "garrafa"
                    | "tradicional"
                    | "extraforte"
                    | "branco"
                    | "carioca"
                    | "refinado"
                    | "integral"
                    | "kg"
                    | "g"
                    | "ml"
                    | "l"
                    | "lt"
                    | "un"
                    | "rolos"
                    | "rolo"
            ) && !t.chars().all(|c| c.is_ascii_digit())
        })
        .collect();

    if filtered.is_empty() {
        return norm.trim().to_string();
    }
    let joined = filtered.join(" ");
    if joined.contains("papel higien") {
        return "papel higienico".to_string();
    }
    if joined.contains("molho tomate") || (joined.contains("molho") && joined.contains("tomate")) {
        return "molho de tomate".to_string();
    }
    if joined.contains("peito frango") {
        return "peito de frango".to_string();
    }
    if joined.contains("sabao po") {
        return "sabao em po".to_string();
    }
    if joined.contains("agua sanitaria") {
        return "agua sanitaria".to_string();
    }
    if joined.contains("creme dental") {
        return "creme dental".to_string();
    }
    if joined.contains("pao forma") {
        return "pao de forma".to_string();
    }
    if joined.contains("leite") && joined.contains("lactose") {
        return "leite sem lactose".to_string();
    }
    if joined.contains("leite") && joined.contains("desnat") {
        return "leite desnatado".to_string();
    }
    if joined.contains("feijao") && joined.contains("preto") {
        return "feijao preto".to_string();
    }
    if joined.starts_with("arroz") {
        return "arroz".to_string();
    }
    if joined.starts_with("feijao") {
        return "feijao".to_string();
    }
    if joined.starts_with("cafe") {
        return "cafe".to_string();
    }
    if joined.starts_with("leite") {
        return "leite".to_string();
    }
    if joined.starts_with("oleo") {
        return "oleo".to_string();
    }
    if joined.starts_with("acucar") {
        return "acucar".to_string();
    }
    if joined.starts_with("detergente") {
        return "detergente".to_string();
    }
    if joined.starts_with("macarrao") {
        return "macarrao".to_string();
    }
    filtered.into_iter().take(3).collect::<Vec<_>>().join(" ")
}

fn default_pack_for_intent(intent_key: &str) -> Option<&'static str> {
    match intent_key {
        "arroz" => Some("5kg"),
        "feijao" | "feijao preto" => Some("1kg"),
        "leite" | "leite sem lactose" | "leite desnatado" => Some("1L"),
        "cafe" => Some("500g"),
        "oleo" => Some("900ml"),
        "acucar" => Some("1kg"),
        "macarrao" => Some("500g"),
        "farinha trigo" => Some("1kg"),
        "detergente" => Some("500ml"),
        "sabao em po" => Some("1,6kg"),
        "agua sanitaria" | "desinfetante" | "amaciante" => Some("2L"),
        "papel higienico" => Some("12 rolos"),
        "creme dental" => Some("90g"),
        "manteiga" | "requeijao" => Some("200g"),
        _ => None,
    }
}

fn preset_items(name: &str) -> Option<(String, Vec<(&'static str, i64)>)> {
    match name {
        "semana" => Some((
            "Compra da semana montada com os itens mais populares e equivalentes da sua cidade.".to_string(),
            vec![
                ("Arroz branco 5kg", 1),
                ("Feijão carioca 1kg", 1),
                ("Óleo de soja 900ml", 1),
                ("Café 500g", 1),
                ("Leite integral 1L", 4),
                ("Açúcar refinado 1kg", 1),
                ("Macarrão espaguete 500g", 2),
                ("Molho de tomate 300g", 2),
                ("Peito de frango 1kg", 1),
                ("Detergente 500ml", 2),
                ("Papel higiênico 12 rolos", 1),
            ],
        )),
        "cesta" => Some((
            "Cesta básica essencial pronta para comparar nos supermercados.".to_string(),
            vec![
                ("Arroz branco 5kg", 1),
                ("Feijão carioca 1kg", 2),
                ("Óleo de soja 900ml", 1),
                ("Café 500g", 1),
                ("Açúcar refinado 1kg", 1),
                ("Leite integral 1L", 4),
                ("Farinha de trigo 1kg", 1),
            ],
        )),
        "cafe_manha" => Some((
            "Seleção de café da manhã com marcas líderes e opções equivalentes.".to_string(),
            vec![
                ("Café 500g", 1),
                ("Leite integral 1L", 2),
                ("Pão de forma", 1),
                ("Manteiga 200g", 1),
                ("Queijo mussarela", 1),
                ("Requeijão 200g", 1),
                ("Ovos 12un", 1),
            ],
        )),
        "churrasco" => Some((
            "Lista prática de churrasco pronta para comparar preços.".to_string(),
            vec![
                ("Alcatra bovina 1kg", 1),
                ("Linguiça toscana 1kg", 1),
                ("Coxa e sobrecoxa 1kg", 1),
                ("Pão de alho", 1),
                ("Cerveja lata 350ml", 12),
                ("Refrigerante cola 2L", 2),
            ],
        )),
        "limpeza" => Some((
            "Itens essenciais de limpeza e higiene escolhidos por custo-benefício.".to_string(),
            vec![
                ("Sabão em pó 1,6kg", 1),
                ("Detergente 500ml", 3),
                ("Água sanitária 2L", 1),
                ("Desinfetante 2L", 1),
                ("Amaciante 2L", 1),
                ("Papel higiênico 12 rolos", 1),
                ("Sabonete 90g", 4),
            ],
        )),
        _ => None,
    }
}

fn split_freeform_clauses(prompt: &str) -> Vec<String> {
    static RE_AND: OnceLock<Regex> = OnceLock::new();
    // Protege expressoes comuns com " e " antes de quebrar por conjuncao
    let protected = prompt
        .replace("torrado e moido", "torrado_e_moido")
        .replace("torrado e moído", "torrado_e_moido")
        .replace("coxa e sobrecoxa", "coxa_e_sobrecoxa")
        .replace("frios e laticinios", "frios_e_laticinios");

    let re_and = RE_AND.get_or_init(|| Regex::new(r"(?i)\s+e\s+").unwrap());
    let mut clauses = Vec::new();
    for line in protected.split(['\n', '\r', ',', ';', '|']) {
        for part in re_and.split(line) {
            let restored = part
                .replace("torrado_e_moido", "torrado e moido")
                .replace("coxa_e_sobrecoxa", "coxa e sobrecoxa")
                .replace("frios_e_laticinios", "frios e laticinios")
                .trim()
                .to_string();
            if !restored.is_empty() {
                clauses.push(restored);
            }
        }
    }
    clauses
}

pub fn interpret_prompt_local(prompt: &str) -> (String, Vec<PlannedIntent>) {
    let norm_full = normalize_text(prompt);
    let mut base_summary = "Lista inteligente montada com os itens mais populares e melhores equivalentes.".to_string();
    let mut intents: Vec<PlannedIntent> = Vec::new();

    let mut matched_preset_phrase: Option<&str> = None;
    let preset_key = if norm_full.contains("compra da semana") || norm_full.contains("compras da semana") {
        matched_preset_phrase = Some("compra da semana");
        Some("semana")
    } else if norm_full.contains("cesta basica") {
        matched_preset_phrase = Some("cesta basica");
        Some("cesta")
    } else if norm_full.contains("cafe da manha") {
        matched_preset_phrase = Some("cafe da manha");
        Some("cafe_manha")
    } else if norm_full.contains("churrasco") {
        matched_preset_phrase = Some("churrasco");
        Some("churrasco")
    } else if norm_full == "limpeza" || norm_full.contains("lista de limpeza") || norm_full.contains("itens de limpeza") {
        matched_preset_phrase = Some("limpeza");
        Some("limpeza")
    } else {
        None
    };

    if let Some(pk) = preset_key {
        if let Some((sum, items)) = preset_items(pk) {
            base_summary = sum;
            for (raw, qty) in items {
                let ik = canonical_intent_key(raw);
                let pack = extract_pack_info(raw).map(|p| format_pack_label(p.qty, p.unit));
                intents.push(PlannedIntent {
                    intent_key: ik,
                    display_label: raw.to_string(),
                    search_query: raw.to_string(),
                    quantity: qty,
                    preferred_brand: None,
                    preferred_pack: pack,
                    user_specified_brand_or_pack: false,
                });
            }
        }
    }

    // Remove o gatilho de preset e frases introdutorias para ler modificadores ou itens livres
    let mut remainder = prompt.to_string();
    if let Some(phrase) = matched_preset_phrase {
        let re_p = Regex::new(&format!("(?i){}", regex::escape(phrase))).ok();
        if let Some(re) = re_p {
            remainder = re.replace_all(&remainder, " ").to_string();
        }
        remainder = remainder
            .trim()
            .trim_start_matches(|c: char| !c.is_alphanumeric())
            .to_string();
        if remainder.to_lowercase().starts_with("com ") {
            remainder = remainder[4..].to_string();
        }
    } else {
        for lead in ["quero ", "preciso de ", "preciso ", "comprar ", "montar ", "lista de ", "lista com ", "com "] {
            let low = remainder.trim_start().to_lowercase();
            if low.starts_with(lead) {
                remainder = remainder.trim_start()[lead.len()..].to_string();
                break;
            }
        }
    }

    for clause in split_freeform_clauses(&remainder) {
        let low_clause = normalize_text(&clause);
        if matches!(
            low_clause.as_str(),
            "com" | "itens" | "produtos" | "lista" | "compra" | "compras" | "por favor"
        ) || low_clause.len() < 2
        {
            continue;
        }
        let Some(parsed) = parse_basket_line(&clause) else {
            continue;
        };
        let ik = canonical_intent_key(&parsed.query);
        let explicit_pack = parsed.desired_pack.map(|p| format_pack_label(p.qty, p.unit));
        let query_norm = normalize_text(&parsed.query);
        let tokens = tokenize_for_search(&query_norm);
        let has_brand_hint = tokens.len() >= 3 || explicit_pack.is_some();

        let new_item = PlannedIntent {
            intent_key: ik.clone(),
            display_label: parsed.query.clone(),
            search_query: parsed.query.clone(),
            quantity: parsed.quantity,
            preferred_brand: None,
            preferred_pack: explicit_pack,
            user_specified_brand_or_pack: has_brand_hint,
        };

        // Se ja veio de um preset e o usuario citou o mesmo item (ex: "4 leite sem lactose"), atualiza em vez de duplicar
        if let Some(pos) = intents.iter().position(|it| {
            it.intent_key == ik
                || (ik.starts_with(&it.intent_key) && !it.intent_key.is_empty())
                || (it.intent_key.starts_with(&ik) && !ik.is_empty())
        }) {
            intents[pos] = new_item;
        } else {
            intents.push(new_item);
        }
    }

    if intents.is_empty() {
        let (_, fallback_items) = preset_items("semana").unwrap();
        for (raw, qty) in fallback_items {
            intents.push(PlannedIntent {
                intent_key: canonical_intent_key(raw),
                display_label: raw.to_string(),
                search_query: raw.to_string(),
                quantity: qty,
                preferred_brand: None,
                preferred_pack: extract_pack_info(raw).map(|p| format_pack_label(p.qty, p.unit)),
                user_specified_brand_or_pack: false,
            });
        }
    }

    (base_summary, intents.into_iter().take(20).collect())
}

pub fn detect_local_clarifications(
    prompt: &str,
    intents: &[PlannedIntent],
    prefs: &[UserPreferenceRow],
) -> Vec<ClarificationQuestion> {
    let norm_prompt = normalize_text(prompt);
    // Se usuario pediu um atalho pronto (compra da semana, cesta basica, etc.), nao bombardeia com perguntas
    if norm_prompt.contains("compra da semana")
        || norm_prompt.contains("cesta basica")
        || norm_prompt.contains("cafe da manha")
        || norm_prompt.contains("churrasco")
        || norm_prompt == "limpeza"
    {
        return Vec::new();
    }

    let learned_keys: HashSet<&str> = prefs.iter().map(|p| p.intent_key.as_str()).collect();
    let mut out = Vec::new();

    for it in intents {
        if out.len() >= 3 {
            break;
        }
        if it.user_specified_brand_or_pack || learned_keys.contains(it.intent_key.as_str()) {
            continue;
        }
        let q_tokens = tokenize_for_search(&normalize_text(&it.display_label));
        // So pergunta quando veio muito generico (1 ou 2 palavras sem embalagem/subtipo)
        if q_tokens.len() > 2 || extract_pack_info(&it.display_label).is_some() {
            continue;
        }

        let spec: Option<(&str, &str, &[&str])> = match it.intent_key.as_str() {
            "banana" => Some((
                "Qual tipo de banana e que quantidade você prefere?",
                "Banana Prata 1kg",
                &["Banana Prata 1kg", "Banana Nanica 1kg", "Banana Prata 2kg", "Banana Maçã 1kg"],
            )),
            "queijo" => Some((
                "Qual tipo e peso de queijo você procura?",
                "Queijo Mussarela 400g",
                &["Queijo Mussarela 400g", "Queijo Prato 400g", "Queijo Minas 500g"],
            )),
            "carne" => Some((
                "Qual corte de carne e quantidade você quer comparar?",
                "Patinho bovino 1kg",
                &["Carne moída 1kg", "Patinho bovino 1kg", "Alcatra bovina 1kg", "Coxão mole 1kg"],
            )),
            "frango" => Some((
                "Qual corte de frango e quantidade você prefere?",
                "Peito de frango 1kg",
                &["Peito de frango 1kg", "Filé de frango 1kg", "Coxa e sobrecoxa 1kg", "Frango inteiro"],
            )),
            "leite" => Some((
                "Qual tipo de leite e quantos litros você quer?",
                "Leite integral 1L",
                &["4x Leite integral 1L", "6x Leite integral 1L", "Leite desnatado 1L", "Leite sem lactose 1L"],
            )),
            "arroz" => Some((
                "Qual tamanho de pacote de arroz você prefere?",
                "Arroz branco 5kg",
                &["Arroz branco 5kg", "Arroz branco 1kg", "Arroz parboilizado 5kg", "Arroz integral 1kg"],
            )),
            "feijao" => Some((
                "Qual tipo de feijão e quantidade você prefere?",
                "Feijão carioca 1kg",
                &["Feijão carioca 1kg", "Feijão preto 1kg", "2x Feijão carioca 1kg"],
            )),
            "cafe" => Some((
                "Qual estilo de café e tamanho de embalagem?",
                "Café tradicional 500g",
                &["Café tradicional 500g", "Café extraforte 500g", "Café 250g", "Café em cápsulas"],
            )),
            "refrigerante" => Some((
                "Qual sabor e tamanho de refrigerante você prefere?",
                "Refrigerante cola 2L",
                &["Refrigerante cola 2L", "Refrigerante guaraná 2L", "Refrigerante zero 2L"],
            )),
            "cerveja" => Some((
                "Qual estilo/embalagem e quantidade de cerveja?",
                "6x Cerveja lata 350ml",
                &["6x Cerveja lata 350ml", "12x Cerveja lata 350ml", "6x Cerveja long neck"],
            )),
            "suco" => Some((
                "Qual sabor e tamanho de suco você prefere?",
                "Suco de laranja 1L",
                &["Suco de laranja 1L", "Suco de uva integral 1,5L", "Suco em pó"],
            )),
            _ => None,
        };

        if let Some((question, def_item, opts)) = spec {
            out.push(ClarificationQuestion {
                intent_key: it.intent_key.clone(),
                question: question.to_string(),
                suggested_default: def_item.to_string(),
                quick_options: opts.iter().map(|s| s.to_string()).collect(),
            });
        }
    }
    out
}

pub fn parse_llm_plan_json(raw_text: &str) -> Option<LlmPlanEnvelope> {
    let trimmed = raw_text.trim();
    let json_slice = match (trimmed.find('{'), trimmed.rfind('}')) {
        (Some(s), Some(e)) if e >= s => &trimmed[s..=e],
        _ => trimmed,
    };
    serde_json::from_str::<LlmPlanEnvelope>(json_slice).ok()
}

async fn call_codex_cli_text(model: &str, prompt_text: &str) -> Option<String> {
    let effort = std::env::var("CODEX_REASONING_EFFORT")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "medium".to_string());

    let schema = serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["summary", "items", "clarifications"],
        "properties": {
            "summary": { "type": "string" },
            "items": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["intent", "searchQuery", "quantity", "preferredBrand", "preferredPack"],
                    "properties": {
                        "intent": { "type": "string" },
                        "searchQuery": { "type": "string" },
                        "quantity": { "type": "integer", "minimum": 1, "maximum": 30 },
                        "preferredBrand": { "type": ["string", "null"] },
                        "preferredPack": { "type": ["string", "null"] }
                    }
                }
            },
            "clarifications": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["intentKey", "question", "suggestedDefault", "quickOptions"],
                    "properties": {
                        "intentKey": { "type": "string" },
                        "question": { "type": "string" },
                        "suggestedDefault": { "type": "string" },
                        "quickOptions": {
                            "type": "array",
                            "items": { "type": "string" }
                        }
                    }
                }
            }
        }
    });

    let tmp_id = Uuid::new_v4().to_string();
    let schema_path = std::env::temp_dir().join(format!("cesta-codex-schema-{tmp_id}.json"));
    let out_path = std::env::temp_dir().join(format!("cesta-codex-out-{tmp_id}.json"));

    if std::fs::write(&schema_path, schema.to_string()).is_err() {
        return None;
    }

    let effort_cfg = format!("model_reasoning_effort=\"{effort}\"");
    let schema_str = schema_path.to_string_lossy().to_string();
    let out_str = out_path.to_string_lossy().to_string();

    let mut cmd = if cfg!(windows) {
        let mut c = tokio::process::Command::new("cmd");
        c.args([
            "/C",
            "codex",
            "exec",
            "--ignore-user-config",
            "--ephemeral",
            "--skip-git-repo-check",
            "-s",
            "read-only",
            "-m",
            model,
            "-c",
            &effort_cfg,
            "--output-schema",
            &schema_str,
            "-o",
            &out_str,
            "-",
        ]);
        c
    } else {
        let mut c = tokio::process::Command::new("codex");
        c.args([
            "exec",
            "--ignore-user-config",
            "--ephemeral",
            "--skip-git-repo-check",
            "-s",
            "read-only",
            "-m",
            model,
            "-c",
            &effort_cfg,
            "--output-schema",
            &schema_str,
            "-o",
            &out_str,
            "-",
        ]);
        c
    };

    cmd.stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[Codex LLM] Falha ao iniciar codex CLI: {e}");
            let _ = std::fs::remove_file(&schema_path);
            return None;
        }
    };

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(prompt_text.as_bytes()).await;
        let _ = stdin.shutdown().await;
    }

    let wait_res = tokio::time::timeout(Duration::from_secs(55), child.wait_with_output()).await;
    let output_text = match wait_res {
        Ok(Ok(out)) => {
            if out.status.success() {
                std::fs::read_to_string(&out_path).ok()
            } else {
                let err_snippet = String::from_utf8_lossy(&out.stderr);
                eprintln!(
                    "[Codex LLM] codex exec falhou ({}): {}",
                    out.status,
                    err_snippet.chars().take(180).collect::<String>()
                );
                None
            }
        }
        Ok(Err(e)) => {
            eprintln!("[Codex LLM] Erro aguardando codex: {e}");
            None
        }
        Err(_) => {
            eprintln!("[Codex LLM] Timeout (>55s) chamando codex exec ({model} {effort})");
            None
        }
    };

    let _ = std::fs::remove_file(&schema_path);
    let _ = std::fs::remove_file(&out_path);
    output_text
}

async fn interpret_prompt_llm(
    client: &Client,
    prompt: &str,
    prefs: &[UserPreferenceRow],
) -> Option<(String, Option<String>, &'static str, Vec<PlannedIntent>, Vec<ClarificationQuestion>)> {
    let llm = current_llm_status();
    if !llm.configured {
        return None;
    }

    let pref_lines: Vec<String> = prefs
        .iter()
        .take(15)
        .map(|p| {
            format!(
                "- {}: produto=\"{}\", marca={}, tamanho={}",
                p.intent_key,
                p.preferred_name.as_deref().unwrap_or(""),
                p.preferred_brand.as_deref().unwrap_or("-"),
                p.preferred_pack.as_deref().unwrap_or("-")
            )
        })
        .collect();
    let pref_block = if pref_lines.is_empty() {
        "Nenhuma preferencia salva ainda.".to_string()
    } else {
        pref_lines.join("\n")
    };

    let sys_prompt = format!(
        "Voce e o assistente de compras do Cesta Facil (supermercados no Brasil). \
         Converta o pedido do usuario em uma lista objetiva de supermercado em JSON estrito. \
         1) Se o usuario pedir uma lista pronta ('compra da semana', 'churrasco', 'cafe da manha'), expanda nos itens tipicos (6-12 itens) e deixe clarifications=[]. \
         2) Para cada item pedido, preencha 'items' com quantity (inteiro >=1), intent (chave simples sem acento ex: 'banana', 'arroz', 'leite', 'cafe', 'queijo'), \
         searchQuery (melhor termo padrao mais vendido no Brasil ex: 'Banana Prata 1kg', 'Arroz branco 5kg'), preferredBrand e preferredPack (null se nao especificado). \
         3) IMPORTANTE: Se algum item estiver vago/incompleto sem variedade ou quantidade/tamanho claro (ex: usuario disse apenas 'banana', 'queijo', 'carne', 'leite', 'refrigerante', 'cafe') \
         E NAO existir preferencia salva para esse intent abaixo, adicione ate 3 perguntas curtas em 'clarifications' (caso contrario use clarifications=[]). \
         Cada pergunta deve ter intentKey, question amigavel em portugues (ex: 'Qual tipo de banana e quantidade você prefere?'), suggestedDefault (o mais vendido ex: 'Banana Prata 1kg') e quickOptions (3-4 opcoes praticas). \
         Preferencias ja aprendidas deste usuario:\n{pref_block}\n\
         Responda EXCLUSIVAMENTE JSON valido com summary, items e clarifications."
    );

    let raw_text = match llm.provider {
        Some("codex") => {
            let model = llm.model.clone()?;
            let full_prompt = format!("{sys_prompt}\n\nPedido do usuario: {prompt}");
            call_codex_cli_text(&model, &full_prompt).await?
        }
        Some("gemini") => {
            let api_key = std::env::var("GEMINI_API_KEY").ok()?;
            let model = llm.model.clone()?;
            let url = format!(
                "https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent?key={api_key}"
            );
            let body = serde_json::json!({
                "contents": [{ "parts": [{ "text": format!("{sys_prompt}\n\nPedido do usuario: {prompt}") }] }],
                "generationConfig": {
                    "responseMimeType": "application/json",
                    "temperature": 0.1
                }
            });
            let resp = client
                .post(&url)
                .timeout(Duration::from_secs(10))
                .json(&body)
                .send()
                .await
                .ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let val: serde_json::Value = resp.json().await.ok()?;
            val.pointer("/candidates/0/content/parts/0/text")
                .and_then(|v| v.as_str())
                .map(ToString::to_string)?
        }
        Some("openai") => {
            let api_key = std::env::var("OPENAI_API_KEY").ok()?;
            let model = llm.model.clone()?;
            let body = serde_json::json!({
                "model": model,
                "temperature": 0.1,
                "response_format": { "type": "json_object" },
                "messages": [
                    { "role": "system", "content": sys_prompt },
                    { "role": "user", "content": prompt }
                ]
            });
            let resp = client
                .post("https://api.openai.com/v1/chat/completions")
                .timeout(Duration::from_secs(10))
                .bearer_auth(api_key)
                .json(&body)
                .send()
                .await
                .ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let val: serde_json::Value = resp.json().await.ok()?;
            val.pointer("/choices/0/message/content")
                .and_then(|v| v.as_str())
                .map(ToString::to_string)?
        }
        _ => return None,
    };

    let env = parse_llm_plan_json(&raw_text)?;
    let raw_items = env.items?;
    if raw_items.is_empty() {
        return None;
    }

    let intents: Vec<PlannedIntent> = raw_items
        .into_iter()
        .take(20)
        .filter(|it| !it.search_query.trim().is_empty())
        .map(|it| {
            let ik = canonical_intent_key(&it.intent);
            let sq = it.search_query.trim().to_string();
            let has_explicit = it.preferred_brand.is_some();
            PlannedIntent {
                intent_key: if ik.is_empty() {
                    canonical_intent_key(&sq)
                } else {
                    ik
                },
                display_label: sq.clone(),
                search_query: sq,
                quantity: it.quantity.clamp(1, 30),
                preferred_brand: it.preferred_brand.filter(|s| !s.trim().is_empty()),
                preferred_pack: it.preferred_pack.filter(|s| !s.trim().is_empty()),
                user_specified_brand_or_pack: has_explicit,
            }
        })
        .collect();

    if intents.is_empty() {
        return None;
    }
    let summary = env
        .summary
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Lista inteligente interpretada por IA com base nos mais vendidos.".to_string());
    let learned_keys: HashSet<String> = prefs.iter().map(|p| p.intent_key.clone()).collect();
    let clarifications: Vec<ClarificationQuestion> = env
        .clarifications
        .unwrap_or_default()
        .into_iter()
        .take(3)
        .map(|mut c| {
            let norm_k = canonical_intent_key(&c.intent_key);
            if !norm_k.is_empty() {
                c.intent_key = norm_k;
            }
            c
        })
        .filter(|c| !c.question.trim().is_empty() && !learned_keys.contains(&c.intent_key))
        .collect();

    let engine_name = llm.provider.unwrap_or("llm");
    Some((summary, llm.model, engine_name, intents, clarifications))
}

fn fetch_candidates_for_query(
    conn: &Connection,
    city_id: &str,
    query: &str,
) -> rusqlite::Result<Vec<CandidateRaw>> {
    let norm = normalize_text(query);
    let tokens: Vec<String> = tokenize_for_search(&norm)
        .into_iter()
        .filter(|t| {
            !matches!(
                t.as_str(),
                "de" | "da" | "do" | "das" | "dos" | "com" | "sem" | "para" | "em" | "na" | "no" | "e" | "tipo"
            )
        })
        .take(5)
        .collect();
    if tokens.is_empty() {
        return Ok(Vec::new());
    }

    let text_only: Vec<String> = tokens
        .iter()
        .filter(|t| {
            !t.chars().all(|c| c.is_ascii_digit())
                && !matches!(t.as_str(), "kg" | "g" | "ml" | "l" | "lt" | "un" | "rolos")
        })
        .cloned()
        .collect();
    let base_toks = if text_only.is_empty() { &tokens } else { &text_only };

    let fts_and = base_toks
        .iter()
        .map(|t| format!("normalized_name:{}*", t.replace('"', "")))
        .collect::<Vec<_>>()
        .join(" ");

    let mut stmt = conn.prepare(
        "SELECT
           p.ean, p.raw_name, p.normalized_name, p.brand, p.category,
           p.pack_qty, p.pack_unit, p.price_cents, p.price_per_base_unit, p.store_id
         FROM products_fts f
         JOIN products p ON p.id = f.rowid
         JOIN stores s ON s.id = p.store_id
         WHERE products_fts MATCH ?1
           AND s.city_id = ?2
           AND p.available = 1
           AND p.price_cents > 0
         LIMIT 280",
    )?;
    let mut rows: Vec<CandidateRaw> = stmt
        .query_map(params![fts_and, city_id], |r| {
            let pu_str: Option<String> = r.get(6)?;
            Ok(CandidateRaw {
                ean: r.get(0)?,
                raw_name: r.get(1)?,
                normalized_name: r.get(2)?,
                brand: r.get(3)?,
                category: r.get(4)?,
                pack_qty: r.get(5)?,
                pack_unit: pu_str.as_deref().and_then(PackUnit::from_str),
                price_cents: r.get(7)?,
                price_per_base_unit: r.get(8)?,
                store_id: r.get(9)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;

    if rows.is_empty() && base_toks.len() >= 2 {
        let fts_first = format!("normalized_name:{}*", base_toks[0].replace('"', ""));
        rows = stmt
            .query_map(params![fts_first, city_id], |r| {
                let pu_str: Option<String> = r.get(6)?;
                Ok(CandidateRaw {
                    ean: r.get(0)?,
                    raw_name: r.get(1)?,
                    normalized_name: r.get(2)?,
                    brand: r.get(3)?,
                    category: r.get(4)?,
                    pack_qty: r.get(5)?,
                    pack_unit: pu_str.as_deref().and_then(PackUnit::from_str),
                    price_cents: r.get(7)?,
                    price_per_base_unit: r.get(8)?,
                    store_id: r.get(9)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
    }

    Ok(rows)
}

#[allow(clippy::too_many_arguments)]
pub fn resolve_smart_basket_sync(
    conn: &Connection,
    city_id: &str,
    profile_id: &str,
    summary: String,
    engine: String,
    model: Option<String>,
    intents: Vec<PlannedIntent>,
    mut clarifications: Vec<ClarificationQuestion>,
) -> rusqlite::Result<SmartPlanResponse> {
    let prefs = list_user_preferences(conn, profile_id)?;
    let pref_map: HashMap<String, &UserPreferenceRow> = prefs
        .iter()
        .map(|p| (p.intent_key.clone(), p))
        .collect();

    let mut resolved_items = Vec::with_capacity(intents.len());

    for intent in intents {
        let pref = pref_map.get(&intent.intent_key).copied();
        let learned_pack = pref.and_then(|p| p.preferred_pack.as_deref());
        let learned_brand = pref.and_then(|p| p.preferred_brand.as_deref());
        let learned_ean = pref.and_then(|p| p.preferred_ean.as_deref());
        let learned_name = pref.and_then(|p| p.preferred_name.as_deref());

        let effective_pack_str: Option<String> = intent
            .preferred_pack
            .clone()
            .or_else(|| learned_pack.map(ToString::to_string))
            .or_else(|| default_pack_for_intent(&intent.intent_key).map(ToString::to_string));
        let desired_pack = effective_pack_str.as_deref().and_then(extract_pack_info);

        // Se ha marca/produto aprendido e o usuario nao especificou outro, enriquecemos a busca
        let query_to_search = if let Some(ln) = learned_name {
            if !intent.user_specified_brand_or_pack {
                intent.search_query.clone()
            } else {
                ln.to_string()
            }
        } else {
            intent.search_query.clone()
        };

        let mut raw_rows = fetch_candidates_for_query(conn, city_id, &query_to_search)?;
        if let Some(ln) = learned_name {
            if raw_rows.len() < 3 {
                let extra = fetch_candidates_for_query(conn, city_id, ln)?;
                raw_rows.extend(extra);
            }
        }
        // Tambem busca pela base sem tamanho para ter boas opcoes de troca (equivalentes)
        if raw_rows.len() < 8 && intent.intent_key.len() >= 3 {
            let broad = fetch_candidates_for_query(conn, city_id, &intent.intent_key)?;
            raw_rows.extend(broad);
        }

        let norm_query = normalize_text(&intent.search_query);
        let text_tokens: Vec<String> = tokenize_for_search(&norm_query)
            .into_iter()
            .filter(|t| {
                !t.chars().all(|c| c.is_ascii_digit())
                    && !matches!(t.as_str(), "kg" | "g" | "ml" | "l" | "lt" | "un" | "rolos")
            })
            .collect();

        // Agrupa SKUs iguais entre mercados (EAN ou nome normalizado) para medir giro real (store_count)
        let mut groups_map: HashMap<String, CandidateGroup> = HashMap::new();
        for r in raw_rows {
            let cat_norm = r.category.as_deref().map(normalize_text).unwrap_or_default();
            if has_excluded_trap(&norm_query, &r.normalized_name, &cat_norm) {
                continue;
            }
            if !text_tokens.is_empty() && !r.normalized_name.contains(&text_tokens[0]) {
                continue;
            }

            let group_key = r
                .ean
                .as_ref()
                .filter(|e| !e.is_empty())
                .cloned()
                .unwrap_or_else(|| r.normalized_name.clone());

            let pack_lbl = match (r.pack_qty, r.pack_unit) {
                (Some(q), Some(u)) => Some(format_pack_label(q, u)),
                _ => None,
            };

            let entry = groups_map.entry(group_key).or_insert_with(|| CandidateGroup {
                raw_name: r.raw_name.clone(),
                normalized_name: r.normalized_name.clone(),
                brand: r.brand.clone(),
                pack_label: pack_lbl,
                pack_qty: r.pack_qty,
                pack_unit: r.pack_unit,
                ean: r.ean.clone(),
                min_price_cents: r.price_cents,
                price_per_base_unit: r.price_per_base_unit,
                stores: HashSet::new(),
            });
            entry.stores.insert(r.store_id);
            if r.price_cents < entry.min_price_cents {
                entry.min_price_cents = r.price_cents;
            }
            if let Some(pbu) = r.price_per_base_unit {
                if entry.price_per_base_unit.map(|cur| pbu < cur).unwrap_or(true) {
                    entry.price_per_base_unit = Some(pbu);
                }
            }
        }

        let global_counts = get_global_choice_counts(conn, &intent.intent_key).unwrap_or_default();
        let groups: Vec<CandidateGroup> = groups_map.into_values().collect();
        let min_group_price = groups.iter().map(|g| g.min_price_cents).min().unwrap_or(1) as f64;

        let mut scored: Vec<(CandidateGroup, f64, &'static str, bool)> = Vec::with_capacity(groups.len());
        for g in groups {
            let store_count = g.stores.len() as f64;
            let mut score = store_count * 18.0;
            let mut badge: &'static str = if g.stores.len() >= 2 {
                "Mais popular"
            } else {
                "Melhor custo-benefício"
            };
            let mut used_learned = false;

            // Aderencia textual aos tokens do pedido + forte bonus se o produto comeca com o item pedido
            let matches_all = text_tokens
                .iter()
                .filter(|t| g.normalized_name.contains(t.as_str()))
                .count();
            score += (matches_all as f64) * 16.0;
            if let Some(first_tok) = text_tokens.first() {
                if g.normalized_name.starts_with(first_tok.as_str()) {
                    score += 36.0;
                }
            }

            // Compatibilidade com tamanho desejado/padrao
            if let Some(dp) = desired_pack {
                if let (Some(pq), Some(pu)) = (g.pack_qty, g.pack_unit) {
                    if pu == dp.unit {
                        let ratio = pq.min(dp.qty) / pq.max(dp.qty);
                        if ratio >= 0.92 {
                            score += 48.0;
                        } else if ratio >= 0.65 {
                            score += 12.0;
                        } else {
                            score -= 22.0;
                        }
                    } else {
                        score -= 15.0;
                    }
                }
            }

            // Aprendizado coletivo (feedback positivo evolutivo)
            if let Some(&gc) = global_counts.get(&g.raw_name.trim().to_lowercase()) {
                score += (gc as f64).min(10.0) * 10.0;
            }

            // Aprendizado pessoal do usuario
            if let Some(ln) = learned_name {
                let exact_ean = learned_ean
                    .zip(g.ean.as_deref())
                    .map(|(a, b)| a == b)
                    .unwrap_or(false);
                let exact_name = normalize_text(ln) == g.normalized_name;
                if exact_ean || exact_name {
                    score += 95.0;
                    badge = "Sua escolha habitual";
                    used_learned = true;
                }
            }
            if !used_learned {
                let brand_target = intent.preferred_brand.as_deref().or(learned_brand);
                if let Some(bt) = brand_target {
                    let bt_norm = normalize_text(bt);
                    let match_brand = g
                        .brand
                        .as_deref()
                        .map(|b| normalize_text(b).contains(&bt_norm))
                        .unwrap_or(false)
                        || g.normalized_name.contains(&bt_norm);
                    if match_brand && !bt_norm.is_empty() {
                        score += 55.0;
                        if learned_brand.is_some() {
                            badge = "Sua marca preferida";
                            used_learned = true;
                        }
                    }
                }
            }

            // Bonus de custo-beneficio (evita puxar itens carissimos sem motivo)
            let rel_price = (min_group_price / (g.min_price_cents.max(1) as f64)).clamp(0.2, 1.0);
            score += rel_price * 14.0;
            if badge == "Mais popular" && rel_price >= 0.95 && g.stores.len() <= 1 {
                badge = "Melhor custo-benefício";
            }

            scored.push((g, score, badge, used_learned));
        }

        scored.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.0.min_price_cents.cmp(&b.0.min_price_cents))
        });

        let mut iter = scored.into_iter();
        if let Some((best, _, best_badge, best_learned)) = iter.next() {
            let best_price = best.min_price_cents;
            let chosen_opt = SmartProductOption {
                raw_name: best.raw_name.clone(),
                brand: best.brand.clone(),
                pack_label: best.pack_label.clone(),
                ean: best.ean.clone(),
                min_price_cents: best_price,
                store_count: best.stores.len() as i64,
                reason_badge: best_badge.to_string(),
                price_diff_cents: 0,
            };

            // Alternativas diversificadas (ate 5 equivalentes)
            let mut alts = Vec::new();
            let mut seen_names = HashSet::new();
            seen_names.insert(best.normalized_name.clone());
            for (alt_g, _, _, _) in iter {
                if alts.len() >= 5 {
                    break;
                }
                if !seen_names.insert(alt_g.normalized_name.clone()) {
                    continue;
                }
                let diff = alt_g.min_price_cents - best_price;
                let alt_badge = if diff < 0 {
                    "Mais em conta".to_string()
                } else if alt_g.stores.len() >= 2 {
                    "Marca popular".to_string()
                } else {
                    "Equivalente".to_string()
                };
                alts.push(SmartProductOption {
                    raw_name: alt_g.raw_name,
                    brand: alt_g.brand,
                    pack_label: alt_g.pack_label,
                    ean: alt_g.ean,
                    min_price_cents: alt_g.min_price_cents,
                    store_count: alt_g.stores.len() as i64,
                    reason_badge: alt_badge,
                    price_diff_cents: diff,
                });
            }

            // Se o usuario tem escolha aprendida/marca especifica, compara usando ela; caso contrario compara equivalente amplo
            let compare_query = if best_learned || intent.user_specified_brand_or_pack {
                chosen_opt.raw_name.clone()
            } else {
                intent.search_query.clone()
            };

            resolved_items.push(SmartBasketItem {
                intent_key: intent.intent_key,
                display_label: intent.display_label,
                query_used: intent.search_query,
                quantity: intent.quantity,
                compare_query,
                chosen: Some(chosen_opt),
                alternatives: alts,
                learned_applied: best_learned,
            });
        } else {
            resolved_items.push(SmartBasketItem {
                intent_key: intent.intent_key,
                display_label: intent.display_label,
                query_used: intent.search_query.clone(),
                quantity: intent.quantity,
                compare_query: intent.search_query,
                chosen: None,
                alternatives: Vec::new(),
                learned_applied: false,
            });
        }
    }

    for c in &mut clarifications {
        if let Some(matched) = resolved_items.iter().find(|it| it.intent_key == c.intent_key) {
            if let Some(ch) = &matched.chosen {
                c.suggested_default = ch.raw_name.clone();
            }
        }
    }

    Ok(SmartPlanResponse {
        city_id: city_id.to_string(),
        engine,
        model,
        summary,
        learned_preferences_count: prefs.len(),
        items: resolved_items,
        clarifications,
    })
}

pub async fn interpret_prompt_auto(
    client: &Client,
    prompt: &str,
    prefs: &[UserPreferenceRow],
) -> (
    String,
    Option<String>,
    String,
    Vec<PlannedIntent>,
    Vec<ClarificationQuestion>,
) {
    if let Some((summary, model, engine, items, clarifications)) =
        interpret_prompt_llm(client, prompt, prefs).await
    {
        return (summary, model, engine.to_string(), items, clarifications);
    }
    let (summary, items) = interpret_prompt_local(prompt);
    let clarifications = detect_local_clarifications(prompt, &items, prefs);
    (summary, None, "smart_local".to_string(), items, clarifications)
}
