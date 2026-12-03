use crate::normalizer::normalize_text;
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionStrategy {
    Query,
    Cookie,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreAdapter {
    Vtex,
    TendaRest,
    GpaSearch,
    HtmlFlyerJacomar,
    HtmlFlyerHiga,
    HtmlMagentoTauste,
}

#[derive(Debug, Clone, Copy)]
pub struct CityConfig {
    pub id: &'static str,
    pub name: &'static str,
    pub state: &'static str,
    pub default_postal_code: &'static str,
    pub sample_neighborhoods: &'static [(&'static str, &'static str)],
}

#[derive(Debug, Clone, Copy)]
pub struct StoreConfig {
    pub id: &'static str,
    pub city_id: &'static str,
    pub name: &'static str,
    pub base_url: &'static str,
    pub city: &'static str,
    pub postal_code: &'static str,
    pub adapter: StoreAdapter,
    pub region_strategy: RegionStrategy,
    pub hide_unavailable_items: bool,
    pub max_concurrency: usize,
    pub min_delay_ms: u64,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverageStoreInfo {
    pub id: &'static str,
    pub city_id: &'static str,
    pub name: &'static str,
    pub format: &'static str,
    pub mode: &'static str,
    pub reason: &'static str,
}

pub const CITIES: &[CityConfig] = &[
    CityConfig {
        id: "curitiba-pr",
        name: "Curitiba",
        state: "PR",
        default_postal_code: "80010000",
        sample_neighborhoods: &[
            ("Centro", "80010000"),
            ("Batel", "80420090"),
            ("Portão", "80610150"),
            ("Santa Felicidade", "82020000"),
        ],
    },
    CityConfig {
        id: "campinas-sp",
        name: "Campinas",
        state: "SP",
        default_postal_code: "13010000",
        sample_neighborhoods: &[
            ("Centro", "13010000"),
            ("Cambuí", "13025000"),
            ("Barão Geraldo", "13084000"),
            ("Taquaral", "13076000"),
        ],
    },
];

pub const ALL_STORES: &[StoreConfig] = &[
    // Curitiba - PR (5 redes API online)
    StoreConfig {
        id: "cwb-muffato",
        city_id: "curitiba-pr",
        name: "Super Muffato",
        base_url: "https://www.supermuffato.com.br",
        city: "Curitiba",
        postal_code: "80010000",
        adapter: StoreAdapter::Vtex,
        region_strategy: RegionStrategy::Query,
        hide_unavailable_items: true,
        max_concurrency: 3,
        min_delay_ms: 100,
    },
    StoreConfig {
        id: "cwb-angeloni",
        city_id: "curitiba-pr",
        name: "Angeloni",
        base_url: "https://www.angeloni.com.br/super",
        city: "Curitiba",
        postal_code: "80010000",
        adapter: StoreAdapter::Vtex,
        region_strategy: RegionStrategy::Query,
        hide_unavailable_items: true,
        max_concurrency: 3,
        min_delay_ms: 100,
    },
    StoreConfig {
        id: "cwb-festval",
        city_id: "curitiba-pr",
        name: "Festval",
        base_url: "https://www.festval.com",
        city: "Curitiba",
        postal_code: "80010000",
        adapter: StoreAdapter::Vtex,
        region_strategy: RegionStrategy::Cookie,
        hide_unavailable_items: false,
        max_concurrency: 3,
        min_delay_ms: 100,
    },
    StoreConfig {
        id: "cwb-atacadao",
        city_id: "curitiba-pr",
        name: "Atacadão",
        base_url: "https://www.atacadao.com.br",
        city: "Curitiba",
        postal_code: "80010000",
        adapter: StoreAdapter::Vtex,
        region_strategy: RegionStrategy::Query,
        hide_unavailable_items: true,
        max_concurrency: 3,
        min_delay_ms: 100,
    },
    StoreConfig {
        id: "cwb-samsclub",
        city_id: "curitiba-pr",
        name: "Sam's Club",
        base_url: "https://www.samsclub.com.br",
        city: "Curitiba",
        postal_code: "80010000",
        adapter: StoreAdapter::Vtex,
        region_strategy: RegionStrategy::Query,
        hide_unavailable_items: true,
        max_concurrency: 3,
        min_delay_ms: 100,
    },
    StoreConfig {
        id: "cwb-jacomar",
        city_id: "curitiba-pr",
        name: "Jacomar",
        base_url: "https://www.jacomar.com.br",
        city: "Curitiba",
        postal_code: "80010000",
        adapter: StoreAdapter::HtmlFlyerJacomar,
        region_strategy: RegionStrategy::Query,
        hide_unavailable_items: true,
        max_concurrency: 2,
        min_delay_ms: 150,
    },
    StoreConfig {
        id: "cwb-paodeacucar",
        city_id: "curitiba-pr",
        name: "Pão de Açúcar",
        base_url: "https://api.vendas.gpa.digital",
        city: "Curitiba",
        postal_code: "80010000",
        adapter: StoreAdapter::GpaSearch,
        region_strategy: RegionStrategy::Query,
        hide_unavailable_items: true,
        max_concurrency: 3,
        min_delay_ms: 120,
    },
    // Campinas - SP (10 redes API/HTML online: 7 VTEX + 1 Tenda REST + 2 HTML Tabloide/Magento)
    StoreConfig {
        id: "cpq-savegnago",
        city_id: "campinas-sp",
        name: "Savegnago",
        base_url: "https://www.savegnago.com.br",
        city: "Campinas",
        postal_code: "13010000",
        adapter: StoreAdapter::Vtex,
        region_strategy: RegionStrategy::Query,
        hide_unavailable_items: true,
        max_concurrency: 3,
        min_delay_ms: 100,
    },
    StoreConfig {
        id: "cpq-covabra",
        city_id: "campinas-sp",
        name: "Covabra",
        base_url: "https://www.covabra.com.br",
        city: "Campinas",
        postal_code: "13010000",
        adapter: StoreAdapter::Vtex,
        region_strategy: RegionStrategy::Query,
        hide_unavailable_items: true,
        max_concurrency: 3,
        min_delay_ms: 100,
    },
    StoreConfig {
        id: "cpq-paguemenos",
        city_id: "campinas-sp",
        name: "Pague Menos",
        base_url: "https://www.superpaguemenos.com.br",
        city: "Campinas",
        postal_code: "13010000",
        adapter: StoreAdapter::Vtex,
        region_strategy: RegionStrategy::Query,
        hide_unavailable_items: false,
        max_concurrency: 3,
        min_delay_ms: 100,
    },
    StoreConfig {
        id: "cpq-oba",
        city_id: "campinas-sp",
        name: "Oba Hortifruti",
        base_url: "https://www.obahortifruti.com.br",
        city: "Campinas",
        postal_code: "13010000",
        adapter: StoreAdapter::Vtex,
        region_strategy: RegionStrategy::Query,
        hide_unavailable_items: true,
        max_concurrency: 3,
        min_delay_ms: 100,
    },
    StoreConfig {
        id: "cpq-atacadao",
        city_id: "campinas-sp",
        name: "Atacadão",
        base_url: "https://www.atacadao.com.br",
        city: "Campinas",
        postal_code: "13010000",
        adapter: StoreAdapter::Vtex,
        region_strategy: RegionStrategy::Query,
        hide_unavailable_items: true,
        max_concurrency: 3,
        min_delay_ms: 100,
    },
    StoreConfig {
        id: "cpq-samsclub",
        city_id: "campinas-sp",
        name: "Sam's Club",
        base_url: "https://www.samsclub.com.br",
        city: "Campinas",
        postal_code: "13010000",
        adapter: StoreAdapter::Vtex,
        region_strategy: RegionStrategy::Query,
        hide_unavailable_items: true,
        max_concurrency: 3,
        min_delay_ms: 100,
    },
    StoreConfig {
        id: "cpq-giga",
        city_id: "campinas-sp",
        name: "Giga Atacado",
        base_url: "https://www.giga.com.vc",
        city: "Campinas",
        postal_code: "13010000",
        adapter: StoreAdapter::Vtex,
        region_strategy: RegionStrategy::Query,
        hide_unavailable_items: true,
        max_concurrency: 3,
        min_delay_ms: 100,
    },
    StoreConfig {
        id: "cpq-tenda",
        city_id: "campinas-sp",
        name: "Tenda Atacado",
        base_url: "https://api.tendaatacado.com.br",
        city: "Campinas",
        postal_code: "13010000",
        adapter: StoreAdapter::TendaRest,
        region_strategy: RegionStrategy::Query,
        hide_unavailable_items: true,
        max_concurrency: 2,
        min_delay_ms: 150,
    },
    StoreConfig {
        id: "cpq-higa",
        city_id: "campinas-sp",
        name: "Higa Atacado",
        base_url: "https://www.higa.com.br",
        city: "Campinas",
        postal_code: "13010000",
        adapter: StoreAdapter::HtmlFlyerHiga,
        region_strategy: RegionStrategy::Query,
        hide_unavailable_items: true,
        max_concurrency: 2,
        min_delay_ms: 150,
    },
    StoreConfig {
        id: "cpq-tauste",
        city_id: "campinas-sp",
        name: "Tauste",
        base_url: "https://tauste.com.br",
        city: "Campinas",
        postal_code: "13010000",
        adapter: StoreAdapter::HtmlMagentoTauste,
        region_strategy: RegionStrategy::Query,
        hide_unavailable_items: true,
        max_concurrency: 2,
        min_delay_ms: 200,
    },
    StoreConfig {
        id: "cpq-paodeacucar",
        city_id: "campinas-sp",
        name: "Pão de Açúcar",
        base_url: "https://api.vendas.gpa.digital",
        city: "Campinas",
        postal_code: "13010000",
        adapter: StoreAdapter::GpaSearch,
        region_strategy: RegionStrategy::Query,
        hide_unavailable_items: true,
        max_concurrency: 3,
        min_delay_ms: 120,
    },
];

pub const CITY_COVERAGE_DIRECTORY: &[CoverageStoreInfo] = &[
    // Curitiba - PR (15 redes: 5 API online + 10 NFC-e / Encarte)
    CoverageStoreInfo { id: "cwb-festval", city_id: "curitiba-pr", name: "Festval", format: "Supermercado", mode: "api_online", reason: "VTEX Intelligent Search (29 unidades na capital)" },
    CoverageStoreInfo { id: "cwb-muffato", city_id: "curitiba-pr", name: "Super Muffato", format: "Supermercado / Hiper", mode: "api_online", reason: "VTEX Intelligent Search (Grupo Muffato)" },
    CoverageStoreInfo { id: "cwb-angeloni", city_id: "curitiba-pr", name: "Angeloni", format: "Supermercado", mode: "api_online", reason: "VTEX Intelligent Search (3 unidades)" },
    CoverageStoreInfo { id: "cwb-atacadao", city_id: "curitiba-pr", name: "Atacadão", format: "Atacarejo", mode: "api_online", reason: "VTEX Intelligent Search (10 unidades)" },
    CoverageStoreInfo { id: "cwb-samsclub", city_id: "curitiba-pr", name: "Sam's Club", format: "Clube de Compras", mode: "api_online", reason: "VTEX Intelligent Search (3 unidades)" },
    CoverageStoreInfo { id: "cwb-paodeacucar", city_id: "curitiba-pr", name: "Pão de Açúcar", format: "Supermercado", mode: "api_online", reason: "API pública de busca GPA (catálogo e preços online)" },
    CoverageStoreInfo { id: "cwb-condor", city_id: "curitiba-pr", name: "Condor", format: "Supermercado / Hiper", mode: "nfce_crowdsourced", reason: "OSuper SPA protegido por Cloudflare WAF (26 lojas)" },
    CoverageStoreInfo { id: "cwb-maxatacadista", city_id: "curitiba-pr", name: "Max Atacadista", format: "Atacarejo", mode: "nfce_crowdsourced", reason: "Grupo Muffato sem API pública aberta no site" },
    CoverageStoreInfo { id: "cwb-jacomar", city_id: "curitiba-pr", name: "Jacomar", format: "Supermercado", mode: "api_online", reason: "Tabloide HTML público (/ofertas, 11 unidades)" },
    CoverageStoreInfo { id: "cwb-carrefour", city_id: "curitiba-pr", name: "Carrefour", format: "Hipermercado / Bairro", mode: "nfce_crowdsourced", reason: "5 lojas; API VTEX retorna 503/anti-bot" },
    CoverageStoreInfo { id: "cwb-assai", city_id: "curitiba-pr", name: "Assaí Atacadista", format: "Atacarejo", mode: "nfce_crowdsourced", reason: "Site protegido por HTTP 403/WAF" },
    CoverageStoreInfo { id: "cwb-agricer", city_id: "curitiba-pr", name: "Agricer", format: "Supermercado", mode: "nfce_crowdsourced", reason: "7 lojas; site institucional/clube sem catálogo JSON" },
    CoverageStoreInfo { id: "cwb-rioverde", city_id: "curitiba-pr", name: "Rio Verde", format: "Supermercado", mode: "nfce_crowdsourced", reason: "3 lojas; portal focado em encartes" },
    CoverageStoreInfo { id: "cwb-italo", city_id: "curitiba-pr", name: "Ítalo Supermercados", format: "Supermercado", mode: "nfce_crowdsourced", reason: "3 lojas; loja online sem API JSON pública" },
    CoverageStoreInfo { id: "cwb-superdia", city_id: "curitiba-pr", name: "Superdia Atacado", format: "Atacarejo", mode: "nfce_crowdsourced", reason: "Site protegido por HTTP 403 / ofertas WhatsApp" },
    CoverageStoreInfo { id: "cwb-circuito", city_id: "curitiba-pr", name: "Circuito Atacado e Varejo", format: "Atacarejo", mode: "nfce_crowdsourced", reason: "Sem e-commerce público aberto" },
    // Campinas - SP (18 redes: 8 API online + 10 NFC-e / Encarte)
    CoverageStoreInfo { id: "cpq-savegnago", city_id: "campinas-sp", name: "Savegnago", format: "Supermercado", mode: "api_online", reason: "VTEX Intelligent Search regionalizado (Campinas)" },
    CoverageStoreInfo { id: "cpq-covabra", city_id: "campinas-sp", name: "Covabra", format: "Supermercado", mode: "api_online", reason: "VTEX Intelligent Search (Campinas)" },
    CoverageStoreInfo { id: "cpq-paguemenos", city_id: "campinas-sp", name: "Pague Menos", format: "Supermercado", mode: "api_online", reason: "VTEX Intelligent Search + catálogo regional RMC" },
    CoverageStoreInfo { id: "cpq-oba", city_id: "campinas-sp", name: "Oba Hortifruti", format: "Hortifrúti / Empório", mode: "api_online", reason: "VTEX Intelligent Search" },
    CoverageStoreInfo { id: "cpq-atacadao", city_id: "campinas-sp", name: "Atacadão", format: "Atacarejo", mode: "api_online", reason: "VTEX Intelligent Search (Dom Pedro / J.B. Dunlop / Jd. Yeda)" },
    CoverageStoreInfo { id: "cpq-samsclub", city_id: "campinas-sp", name: "Sam's Club", format: "Clube de Compras", mode: "api_online", reason: "VTEX Intelligent Search (Campinas)" },
    CoverageStoreInfo { id: "cpq-giga", city_id: "campinas-sp", name: "Giga Atacado", format: "Atacarejo", mode: "api_online", reason: "VTEX Intelligent Search (seller gigavc915)" },
    CoverageStoreInfo { id: "cpq-tenda", city_id: "campinas-sp", name: "Tenda Atacado", format: "Atacarejo", mode: "api_online", reason: "API REST JSON pública (Stoom/Tenda)" },
    CoverageStoreInfo { id: "cpq-paodeacucar", city_id: "campinas-sp", name: "Pão de Açúcar", format: "Supermercado", mode: "api_online", reason: "API pública de busca GPA (catálogo e preços online)" },
    CoverageStoreInfo { id: "cpq-dalben", city_id: "campinas-sp", name: "Dalben Supermercados", format: "Supermercado", mode: "nfce_crowdsourced", reason: "VIPCommerce SPA com api-key autenticada" },
    CoverageStoreInfo { id: "cpq-enxuto", city_id: "campinas-sp", name: "Enxuto Supermercados", format: "Supermercado", mode: "nfce_crowdsourced", reason: "VIPCommerce SPA com api-key autenticada" },
    CoverageStoreInfo { id: "cpq-taquaral", city_id: "campinas-sp", name: "Supermercado Taquaral", format: "Supermercado de Bairro", mode: "nfce_crowdsourced", reason: "VIPCommerce SPA com api-key autenticada" },
    CoverageStoreInfo { id: "cpq-tauste", city_id: "campinas-sp", name: "Tauste", format: "Hipermercado", mode: "api_online", reason: "Catálogo público Magento HTML (Campinas / ofertas)" },
    CoverageStoreInfo { id: "cpq-carrefour", city_id: "campinas-sp", name: "Carrefour", format: "Hipermercado / Bairro", mode: "nfce_crowdsourced", reason: "API VTEX retorna 503/anti-bot" },
    CoverageStoreInfo { id: "cpq-assai", city_id: "campinas-sp", name: "Assaí Atacadista", format: "Atacarejo", mode: "nfce_crowdsourced", reason: "Site protegido por HTTP 403/WAF" },
    CoverageStoreInfo { id: "cpq-paulistao", city_id: "campinas-sp", name: "Paulistão Atacadista", format: "Atacarejo", mode: "nfce_crowdsourced", reason: "VTEX sem sellers públicos retornados para Campinas" },
    CoverageStoreInfo { id: "cpq-higa", city_id: "campinas-sp", name: "Higa Atacado", format: "Atacarejo", mode: "api_online", reason: "Tabloide HTML público (130+ ofertas semanais)" },
    CoverageStoreInfo { id: "cpq-galassi", city_id: "campinas-sp", name: "Galassi", format: "Supermercado de Bairro", mode: "nfce_crowdsourced", reason: "Sem e-commerce próprio (entregas via Rappi)" },
    CoverageStoreInfo { id: "cpq-oxxo", city_id: "campinas-sp", name: "OXXO", format: "Conveniência / Proximidade", mode: "nfce_crowdsourced", reason: "Operação física de proximidade sem catálogo web" },
];

pub const CESTA_BASICA_QUERIES: &[&str] = &[
    "arroz 5kg",
    "feijao carioca 1kg",
    "feijao preto 1kg",
    "leite integral 1l",
    "cafe 500g",
    "oleo de soja 900ml",
    "acucar refinado 1kg",
    "macarrao espaguete 500g",
    "molho de tomate",
    "farinha de trigo 1kg",
    "manteiga 200g",
    "queijo mussarela",
    "peito de frango",
    "ovos brancos",
    "pao de forma",
    "detergente 500ml",
    "sabao em po",
    "papel higienico",
    "biscoito",
    "iogurte",
    "refrigerante 2l",
    "suco 1l",
    "cerveja",
    "azeite 500ml",
    "carne bovina",
    "linguica",
    "presunto",
    "requeijao",
    "achocolatado",
    "shampoo",
    "sabonete",
    "creme dental",
    "agua sanitaria",
    "desinfetante",
    "amaciante",
];

pub fn find_city(city_id: &str) -> Option<&'static CityConfig> {
    CITIES.iter().find(|c| c.id == city_id)
}

pub fn stores_for_city(city_id: Option<&str>) -> Vec<StoreConfig> {
    match city_id {
        Some(cid) if cid != "all" => ALL_STORES
            .iter()
            .copied()
            .filter(|s| s.city_id == cid)
            .collect(),
        _ => ALL_STORES.to_vec(),
    }
}

pub fn coverage_for_city(city_id: &str) -> Vec<CoverageStoreInfo> {
    CITY_COVERAGE_DIRECTORY
        .iter()
        .copied()
        .filter(|c| c.city_id == city_id)
        .collect()
}

pub fn match_physical_store(city_id: &str, raw_store_name: &str) -> (String, String) {
    let norm = normalize_text(raw_store_name);
    let aliases: &[(&str, &str)] = &[
        ("festval", "Festval"),
        ("muffato", "Super Muffato"),
        ("max atacadista", "Max Atacadista"),
        ("condor", "Condor"),
        ("jacomar", "Jacomar"),
        ("carrefour", "Carrefour"),
        ("agricer", "Agricer"),
        ("angeloni", "Angeloni"),
        ("rio verde", "Rio Verde"),
        ("italo", "Ítalo Supermercados"),
        ("atacadao", "Atacadão"),
        ("sams", "Sam's Club"),
        ("sam s", "Sam's Club"),
        ("assai", "Assaí Atacadista"),
        ("superdia", "Superdia Atacado"),
        ("circuito", "Circuito Atacado e Varejo"),
        ("savegnago", "Savegnago"),
        ("dalben", "Dalben Supermercados"),
        ("enxuto", "Enxuto Supermercados"),
        ("covabra", "Covabra"),
        ("tauste", "Tauste"),
        ("pague menos", "Pague Menos"),
        ("galassi", "Galassi"),
        ("taquaral", "Supermercado Taquaral"),
        ("oxxo", "OXXO"),
        ("tenda", "Tenda Atacado"),
        ("higa", "Higa Atacado"),
        ("giga", "Giga Atacado"),
        ("paulistao", "Paulistão Atacadista"),
        ("oba", "Oba Hortifruti"),
        ("pao de acucar", "Pão de Açúcar"),
    ];

    for &(needle, canonical) in aliases {
        if norm.contains(needle) {
            if let Some(entry) = CITY_COVERAGE_DIRECTORY
                .iter()
                .find(|c| c.city_id == city_id && c.name == canonical)
            {
                return (entry.id.to_string(), entry.name.to_string());
            }
        }
    }

    let slug: String = norm
        .split_whitespace()
        .take(3)
        .collect::<Vec<_>>()
        .join("-");
    let prefix = if city_id == "campinas-sp" { "cpq" } else { "cwb" };
    let id = if slug.is_empty() {
        format!("{prefix}-nfce-local")
    } else {
        format!("{prefix}-nfce-{slug}")
    };
    (id, raw_store_name.trim().to_string())
}

pub fn is_grocery_category(name: &str) -> bool {
    let norm = normalize_text(name);
    if norm.is_empty() {
        return false;
    }

    const EXCLUDE: &[&str] = &[
        "automotivo",
        "eletro",
        "eletronico",
        "moveis",
        "cama",
        "mesa e banho",
        "moda",
        "vestuario",
        "calcado",
        "pet",
        "pneu",
        "jardim",
        "tecnologia",
        "informatica",
        "brinquedo",
        "bazar",
        "ferramenta",
        "papelaria",
        "utilidades",
        "casa e",
        "decoracao",
        "esporte",
        "lazer",
        "z: category",
    ];

    if EXCLUDE.iter().any(|ex| norm.contains(ex)) {
        return false;
    }

    const INCLUDE: &[&str] = &[
        "mercearia",
        "alimento",
        "basico",
        "bebida",
        "adega",
        "carne",
        "acougue",
        "ave",
        "peixe",
        "frio",
        "laticinio",
        "congelado",
        "hortifruti",
        "feira",
        "padaria",
        "confeitaria",
        "matinal",
        "limpeza",
        "higiene",
        "perfumaria",
        "beleza",
        "despensa",
        "gastronomia",
        "saudav",
        "bebe",
        "infantil",
        "bomboniere",
        "doce",
        "biscoito",
        "cafe",
        "queijo",
        "rotisserie",
        "marca propria",
        "food service",
        "bem-estar",
        "bem estar",
    ];

    INCLUDE.iter().any(|inc| norm.contains(inc))
}
