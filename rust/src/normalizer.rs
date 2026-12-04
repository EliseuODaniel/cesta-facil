use regex::Regex;
use std::sync::OnceLock;
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackUnit {
    G,
    Ml,
    Un,
}

impl PackUnit {
    pub fn as_str(self) -> &'static str {
        match self {
            PackUnit::G => "g",
            PackUnit::Ml => "ml",
            PackUnit::Un => "un",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "g" => Some(PackUnit::G),
            "ml" => Some(PackUnit::Ml),
            "un" => Some(PackUnit::Un),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PackInfo {
    pub qty: f64,
    pub unit: PackUnit,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BaseUnitPrice {
    pub value: f64,
    pub label: &'static str,
}

pub fn strip_accents(input: &str) -> String {
    input.nfd().filter(|c| !is_combining_mark(*c)).collect()
}

pub fn normalize_text(input: &str) -> String {
    let stripped = strip_accents(input).to_lowercase();
    let mut out = String::with_capacity(stripped.len());
    let mut last_space = true;

    for ch in stripped.chars() {
        let valid = ch.is_ascii_alphanumeric() || matches!(ch, '.' | ',' | '/' | '-');
        if valid {
            out.push(ch);
            last_space = false;
        } else if !last_space {
            out.push(' ');
            last_space = true;
        }
    }

    out.trim().to_string()
}

pub fn tokenize_for_search(input: &str) -> Vec<String> {
    let norm = normalize_text(input);
    let mut spaced = String::with_capacity(norm.len() + 8);
    let mut prev: Option<char> = None;

    for ch in norm.chars() {
        if let Some(p) = prev {
            if (p.is_ascii_digit() && ch.is_ascii_alphabetic())
                || (p.is_ascii_alphabetic() && ch.is_ascii_digit())
            {
                spaced.push(' ');
            }
        }
        spaced.push(ch);
        prev = Some(ch);
    }

    spaced
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | '.' | '/' | '-'))
        .map(str::trim)
        .filter(|t| t.len() >= 2 || (!t.is_empty() && t.chars().all(|c| c.is_ascii_digit())))
        .map(ToString::to_string)
        .collect()
}

pub fn validate_ean(raw: Option<&str>) -> Option<String> {
    let raw = raw?;
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() < 8 || digits.len() > 14 {
        return None;
    }
    if digits.chars().all(|c| c == '0') {
        return None;
    }
    Some(digits)
}

fn parse_pt_number(raw: &str) -> Option<f64> {
    raw.replace(',', ".").parse::<f64>().ok()
}

pub fn extract_pack_info(name: &str) -> Option<PackInfo> {
    static RE_MULTI: OnceLock<Regex> = OnceLock::new();
    static RE_MEASURE: OnceLock<Regex> = OnceLock::new();
    static RE_COUNT: OnceLock<Regex> = OnceLock::new();
    static RE_WITH_COUNT: OnceLock<Regex> = OnceLock::new();

    let norm = normalize_text(name);

    let re_multi = RE_MULTI.get_or_init(|| {
        Regex::new(r"\b(\d{1,3})\s*x\s*(\d+(?:[.,]\d+)?)\s*(kg|g|ml|l|lt|litro|litros)\b").unwrap()
    });
    if let Some(cap) = re_multi.captures(&norm) {
        if let (Ok(count), Some(unit_val)) = (
            cap[1].parse::<f64>(),
            parse_pt_number(&cap[2]),
        ) {
            if count > 0.0 && unit_val > 0.0 {
                return match &cap[3] {
                    "kg" => Some(PackInfo { qty: count * unit_val * 1000.0, unit: PackUnit::G }),
                    "g" => Some(PackInfo { qty: count * unit_val, unit: PackUnit::G }),
                    "ml" => Some(PackInfo { qty: count * unit_val, unit: PackUnit::Ml }),
                    _ => Some(PackInfo { qty: count * unit_val * 1000.0, unit: PackUnit::Ml }),
                };
            }
        }
    }

    let re_measure = RE_MEASURE.get_or_init(|| {
        Regex::new(r"\b(\d+(?:[.,]\d+)?)\s*(kg|kilo|kilos|g|gr|ml|l|lt|litro|litros)\b").unwrap()
    });
    if let Some(cap) = re_measure.captures(&norm) {
        if let Some(val) = parse_pt_number(&cap[1]) {
            if val > 0.0 {
                return match &cap[2] {
                    "kg" | "kilo" | "kilos" => Some(PackInfo { qty: val * 1000.0, unit: PackUnit::G }),
                    "g" | "gr" => Some(PackInfo { qty: val, unit: PackUnit::G }),
                    "ml" => Some(PackInfo { qty: val, unit: PackUnit::Ml }),
                    _ => Some(PackInfo { qty: val * 1000.0, unit: PackUnit::Ml }),
                };
            }
        }
    }

    let re_count = RE_COUNT.get_or_init(|| {
        Regex::new(r"\b(\d{1,3})\s*(rolos?|ovos?|unidades?|unid|un|folhas?|capsulas?|saches?)\b")
            .unwrap()
    });
    if let Some(cap) = re_count.captures(&norm) {
        if let Ok(val) = cap[1].parse::<f64>() {
            if val > 0.0 {
                return Some(PackInfo { qty: val, unit: PackUnit::Un });
            }
        }
    }

    let re_with_count = RE_WITH_COUNT.get_or_init(|| {
        Regex::new(r"\b(?:c/|com|lv|leve)\s*(\d{1,3})\b").unwrap()
    });
    if let Some(cap) = re_with_count.captures(&norm) {
        if let Ok(val) = cap[1].parse::<f64>() {
            if val > 0.0 {
                return Some(PackInfo { qty: val, unit: PackUnit::Un });
            }
        }
    }

    static RE_STANDALONE_KG: OnceLock<Regex> = OnceLock::new();
    let re_standalone_kg = RE_STANDALONE_KG.get_or_init(|| {
        Regex::new(r"\b(?:kg|quilo|kilo)\b").unwrap()
    });
    if re_standalone_kg.is_match(&norm) {
        return Some(PackInfo { qty: 1000.0, unit: PackUnit::G });
    }

    static RE_STANDALONE_L: OnceLock<Regex> = OnceLock::new();
    let re_standalone_l = RE_STANDALONE_L.get_or_init(|| {
        Regex::new(r"\blitro\b").unwrap()
    });
    if re_standalone_l.is_match(&norm) {
        return Some(PackInfo { qty: 1000.0, unit: PackUnit::Ml });
    }

    None
}

pub fn token_synonyms(tok: &str) -> &'static [&'static str] {
    match tok {
        "mussarela" | "mucarela" | "mozarela" | "mozzarella" => {
            &["mussarela", "mucarela", "mozarela", "mozzarella"]
        }
        "iogurte" | "yogurte" | "yogurt" => &["iogurte", "yogurte", "yogurt"],
        "biscoito" | "bolacha" => &["biscoito", "bolacha"],
        "salsicha" | "vina" => &["salsicha", "vina"],
        "mandioca" | "aipim" | "macaxeira" => &["mandioca", "aipim", "macaxeira"],
        "mexerica" | "tangerina" | "bergamota" | "ponkan" => {
            &["mexerica", "tangerina", "bergamota", "ponkan"]
        }
        "caturra" | "nanica" => &["caturra", "nanica"],
        "pao" | "paes" => &["pao", "paes"],
        "ovo" | "ovos" => &["ovo", "ovos"],
        "maca" | "macas" => &["maca", "macas"],
        "limao" | "limoes" => &["limao", "limoes"],
        "mamao" | "mamoes" => &["mamao", "mamoes"],
        "espaguete" | "spaghetti" => &["espaguete", "spaghetti"],
        "shampoo" | "xampu" => &["shampoo", "xampu"],
        _ => &[],
    }
}

pub fn similar_phrase_queries(norm_query: &str) -> Vec<&'static str> {
    const MAP: &[(&str, &[&str])] = &[
        ("sabao em po", &["lava roupas em po", "lava roupas"]),
        ("sabao po", &["lava roupas em po", "lava roupas"]),
        ("sabao liquido", &["lava roupas liquido", "lava roupas"]),
        ("lava roupas", &["sabao em po", "sabao liquido"]),
        ("creme dental", &["pasta de dente", "gel dental"]),
        ("pasta de dente", &["creme dental", "gel dental"]),
        ("agua sanitaria", &["alvejante", "cloro"]),
        ("alvejante", &["agua sanitaria"]),
        ("margarina", &["creme vegetal", "manteiga"]),
        ("manteiga", &["margarina", "creme vegetal"]),
        ("espaguete", &["macarrao"]),
        ("spaghetti", &["macarrao"]),
        ("molho de tomate", &["extrato de tomate", "passata", "polpa de tomate"]),
        ("extrato de tomate", &["molho de tomate", "polpa de tomate"]),
        ("requeijao", &["cream cheese", "queijo cremoso"]),
        ("peito de peru", &["blanquet de peru", "presunto"]),
        ("presunto", &["apresuntado", "peito de peru"]),
        ("patinho", &["coxao mole", "carne moida", "alcatra", "acem"]),
        ("alcatra", &["contra file", "coxao mole", "patinho"]),
        ("carne moida", &["patinho", "acem", "coxao mole"]),
        ("bisteca", &["lombo suino", "pernil suino", "costela suina"]),
        ("tilapia", &["file de peixe", "merluza", "pescada"]),
        ("pao de forma", &["pao tradicional", "pao pullman", "pao integral", "pao fatiado"]),
        ("cream cracker", &["biscoito agua e sal", "cracker", "biscoito salgado"]),
        ("refrigerante cola", &["coca cola", "pepsi", "refrigerante"]),
        ("refrigerante guarana", &["guarana", "refrigerante"]),
        ("cerveja", &["cerveja pilsen", "cerveja puro malte"]),
        ("desinfetante", &["limpador perfumado", "limpador multiuso"]),
        ("multiuso", &["limpador multiuso", "limpador"]),
        ("limpa vidros", &["limpador vidros", "multiuso"]),
        ("detergente", &["lava loucas liquido", "lava loucas"]),
        ("queijo mussarela", &["queijo prato", "queijo fatiado", "queijo"]),
        ("queijo mucarela", &["queijo prato", "queijo fatiado", "queijo"]),
        ("queijo prato", &["queijo mussarela", "queijo fatiado", "queijo"]),
        ("feijao carioca", &["feijao preto", "feijao"]),
        ("feijao preto", &["feijao carioca", "feijao"]),
        ("oleo de soja", &["oleo de milho", "oleo de girassol", "oleo de canola", "oleo composto"]),
        ("shampoo", &["condicionador"]),
        ("xampu", &["condicionador"]),
        ("condicionador", &["creme para pentear", "shampoo"]),
        ("papel toalha", &["toalha de papel"]),
        ("lenco umedecido", &["toalha umedecida"]),
        ("fralda", &["fralda infantil", "fralda descartavel"]),
    ];

    let mut out = Vec::new();
    for &(needle, alts) in MAP {
        if contains_term(norm_query, needle) || norm_query.contains(needle) {
            for &alt in alts {
                if !out.contains(&alt) {
                    out.push(alt);
                }
            }
        }
    }
    out
}

pub fn compute_price_per_base_unit(price_cents: i64, pack: Option<PackInfo>) -> Option<BaseUnitPrice> {
    let pack = pack?;
    if price_cents <= 0 || pack.qty <= 0.0 {
        return None;
    }
    let price_reais = price_cents as f64 / 100.0;
    let (raw_val, label) = match pack.unit {
        PackUnit::G => (price_reais / (pack.qty / 1000.0), "R$/kg"),
        PackUnit::Ml => (price_reais / (pack.qty / 1000.0), "R$/L"),
        PackUnit::Un => (price_reais / pack.qty, "R$/un"),
    };
    let rounded = (raw_val * 100.0).round() / 100.0;
    Some(BaseUnitPrice { value: rounded, label })
}

const GLOBAL_PET_TERMS: &[&str] = &[
    "racao",
    "racoes",
    "cachorro",
    "cachorros",
    "caes",
    "cao",
    "gatos",
    "gato",
    "petisco",
    "pet",
    "dog",
    "cat",
    "filhote",
    "adultos minis",
];

struct CategoryTrapRule {
    query_must_contain: &'static [&'static str],
    query_must_not_contain: &'static [&'static str],
    product_forbidden_terms: &'static [&'static str],
}

const TRAP_RULES: &[CategoryTrapRule] = &[
    CategoryTrapRule {
        query_must_contain: &["arroz"],
        query_must_not_contain: &[
            "arboreo", "doce", "bolinho", "farinha", "vinagre", "biscoito", "bebida",
            "stogonoff", "strogonoff", "risoto", "marmita", "macarrao",
        ],
        product_forbidden_terms: &[
            "arboreo",
            "arroz doce",
            "bolinho",
            "farinha de arroz",
            "vinagre",
            "biscoito de arroz",
            "bebida de arroz",
            "stogonoff",
            "strogonoff",
            "meu menu",
            "prato pronto",
            "macarrao de arroz",
            "risoto",
            "marmita",
        ],
    },
    CategoryTrapRule {
        query_must_contain: &["feijao"],
        query_must_not_contain: &["broto", "bolinho", "caldo", "pronto", "enlatado", "tempero"],
        product_forbidden_terms: &["broto de feijao", "bolinho", "caldinho", "pronto para consumo"],
    },
    CategoryTrapRule {
        query_must_contain: &["leite"],
        query_must_not_contain: &[
            "condensado",
            "creme",
            "doce",
            "coco",
            "po",
            "fermentado",
            "vegetal",
            "aveia",
            "amendoa",
            "soja",
            "achocolatado",
            "composto",
            "chocolate",
            "bombom",
            "biscoito",
            "bolacha",
        ],
        product_forbidden_terms: &[
            "leite condensado",
            "creme de leite",
            "doce de leite",
            "leite de coco",
            "leite em po",
            "leite fermentado",
            "bebida lactea",
            "achocolatado",
            "composto lacteo",
            "leite de aveia",
            "leite de amendoas",
            "sabonete",
            "hidratante",
            "chocolate",
            "bombom",
            "ferrero",
            "biscoito",
            "bolacha",
        ],
    },
    CategoryTrapRule {
        query_must_contain: &["cafe"],
        query_must_not_contain: &[
            "capsula",
            "soluvel",
            "descafeinado",
            "cappuccino",
            "filtro",
            "coador",
            "cafeteira",
            "mexedor",
            "caneca",
            "xicara",
            "latte",
            "drip",
            "bebida",
            "bolo",
            "livro",
            "cafe da manha",
        ],
        product_forbidden_terms: &[
            "capsula",
            "capsulas",
            "dolce gusto",
            "nespresso",
            "cappuccino",
            "filtro de papel",
            "coador",
            "cafeteira",
            "mexedor",
            "palheta",
            "garrafa termica",
            "caneca",
            "xicara",
            "bule",
            "licor",
            "bebida lactea",
            "frappuccino",
            "suplemento",
            "achocolatado",
            "latte",
            "drip",
            "bala de cafe",
            "bolo",
            "livro",
            "cafe da manha",
        ],
    },
    CategoryTrapRule {
        query_must_contain: &["oleo"],
        query_must_not_contain: &[
            "azeite",
            "coco",
            "girassol",
            "canola",
            "milho",
            "corporal",
            "essencial",
            "motor",
            "peroba",
        ],
        product_forbidden_terms: &[
            "oleo corporal",
            "oleo de peroba",
            "oleo essencial",
            "oleo capilar",
            "oleo para motor",
            "oleo bronzeador",
            "sabonete",
            "locao",
            "hidratante",
            "desengripante",
            "lubrificante",
            "wd-40",
            "oleo de banho",
            "oleo de amendoa",
            "shampoo",
            "condicionador",
            "cabelo",
            "protetor",
        ],
    },
    CategoryTrapRule {
        query_must_contain: &["acucar"],
        query_must_not_contain: &["mascav", "demerara", "confeiteiro", "cristal", "baunilha", "esfoliante"],
        product_forbidden_terms: &["esfoliante", "bala", "calda", "algodao doce"],
    },
    CategoryTrapRule {
        query_must_contain: &["frango"],
        query_must_not_contain: &["empanado", "nuggets", "hamburguer", "salsicha", "caldo", "tempero", "lasanha"],
        product_forbidden_terms: &["caldo de galinha", "caldo sabor", "tempero", "salsicha", "nuggets", "lasanha"],
    },
    CategoryTrapRule {
        query_must_contain: &["banana"],
        query_must_not_contain: &[
            "biscoito", "rosquinha", "bolacha", "nesfit", "bebida", "neston", "iogurte",
            "bolo", "doce", "bananinha", "bala", "fini", "cereal", "barra", "granola",
            "passa", "chips", "desidratada", "farinha", "pure",
        ],
        product_forbidden_terms: &[
            "biscoito", "rosquinha", "bolacha", "nesfit", "bebida lactea", "neston",
            "iogurte", "bolo", "doce de", "bananinha", "bala", "fini", "cereal",
            "barra de", "granola", "suco", "chiclete", "shampoo", "sabonete", "condicionador",
            "banana passa", "chips", "desidratada", "farinha de banana",
        ],
    },
    CategoryTrapRule {
        query_must_contain: &["queijo"],
        query_must_not_contain: &[
            "pao", "pizza", "lasanha", "ravioli", "biscoito", "snack",
            "salgadinho", "molho", "creme", "requeijao",
        ],
        product_forbidden_terms: &[
            "pao de queijo", "pizza", "lasanha", "ravioli", "biscoito", "snack",
            "salgadinho", "panetini", "club social", "crostini", "molho de queijo", "creme de queijo",
        ],
    },
    CategoryTrapRule {
        query_must_contain: &["detergente"],
        query_must_not_contain: &["lava loucas", "pastilha", "maquina", "roupa", "po"],
        product_forbidden_terms: &["lava-roupas", "lava roupas", "pastilha", "em po"],
    },
    CategoryTrapRule {
        query_must_contain: &["sabao"],
        query_must_not_contain: &["barra", "liquido", "pedra", "coco"],
        product_forbidden_terms: &["sabonete", "amaciante"],
    },
    CategoryTrapRule {
        query_must_contain: &["papel higienico"],
        query_must_not_contain: &["toalha", "aluminio", "manteiga", "filme"],
        product_forbidden_terms: &["papel toalha", "papel aluminio", "papel manteiga", "lenco umedecido"],
    },
];

fn contains_term(haystack: &str, term: &str) -> bool {
    let padded = format!(" {haystack} ");
    let needle = format!(" {term} ");
    padded.contains(&needle) || (term.contains(' ') && haystack.contains(term))
}

pub fn has_excluded_trap(query_norm: &str, product_norm: &str, category_raw: &str) -> bool {
    let category_norm = normalize_text(category_raw);
    let combined = format!("{product_norm} {category_norm}").trim().to_string();
    let leaf_raw = category_raw
        .rsplit('>')
        .next()
        .map(str::trim)
        .unwrap_or(category_raw);
    let leaf_cat = normalize_text(leaf_raw);
    let product_and_leaf = format!("{product_norm} {leaf_cat}").trim().to_string();

    let query_has_pet = GLOBAL_PET_TERMS.iter().any(|t| contains_term(query_norm, t));
    if !query_has_pet && GLOBAL_PET_TERMS.iter().any(|t| contains_term(&combined, t)) {
        return true;
    }

    for rule in TRAP_RULES {
        if !rule.query_must_contain.iter().all(|t| query_norm.contains(t)) {
            continue;
        }
        if rule.query_must_not_contain.iter().any(|t| query_norm.contains(t)) {
            continue;
        }
        if rule.product_forbidden_terms.iter().any(|t| product_and_leaf.contains(t)) {
            return true;
        }
    }

    false
}
