mod assistant;
mod collector;
mod db;
mod feeds;
mod flyers;
mod memory;
mod nfce;
mod normalizer;
mod optimizer;
mod server;
mod stores;

use crate::collector::{check_city_ceps, crawl_city, CrawlMode};
use crate::db::{
    default_db_path, get_b2b_insights, get_catalog_stats, open_db, upsert_feed_source,
    upsert_flyer_source,
};
use crate::feeds::{sha256_hex, sync_all_feeds};
use crate::flyers::sync_all_flyers;
use crate::optimizer::{compare_basket, CompareMode};
use crate::server::start_server;
use crate::stores::match_physical_store;
use std::sync::{Arc, Mutex};

fn format_brl(cents: Option<i64>) -> String {
    match cents {
        Some(c) => format!("R$ {:.2}", c as f64 / 100.0).replace('.', ","),
        None => "-".to_string(),
    }
}

fn flag_value<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("help");

    let db_path = default_db_path();
    let conn = match open_db(&db_path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Erro ao abrir SQLite ({}): {e}", db_path.display());
            std::process::exit(1);
        }
    };
    let db = Arc::new(Mutex::new(conn));

    match cmd {
        "crawl" => {
            let city_arg = flag_value(&args, "--city").unwrap_or("curitiba-pr");
            let city_opt = if city_arg == "all" {
                None
            } else {
                Some(city_arg)
            };
            let mode = flag_value(&args, "--mode")
                .map(CrawlMode::from_str)
                .unwrap_or(CrawlMode::Hybrid);
            let max_pages = flag_value(&args, "--max-pages")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(3)
                .clamp(1, 10);
            let custom_queries = flag_value(&args, "--queries").map(|val| {
                val.split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
            });

            println!(
                "Iniciando coleta [city={city_arg}, mode={}, max_pages={max_pages}]...",
                mode.as_str()
            );

            match crawl_city(db.clone(), city_opt, mode, max_pages, custom_queries).await {
                Ok(report) => {
                    println!(
                        "\nResumo da coleta ({} ms | RAM RSS {:.2} MB):",
                        report.duration_ms, report.peak_rss_mb
                    );
                    println!("- Requisicoes HTTP: {}", report.requests_count);
                    println!(
                        "- Trafego JSON: {:.1} KB",
                        report.bytes_downloaded as f64 / 1024.0
                    );
                    println!("- Produtos gravados/atualizados: {}", report.products_upserted);
                    println!(
                        "- Redes com sucesso: {}/{}\n",
                        report.stores_ok,
                        report.stores.len()
                    );

                    for s in &report.stores {
                        let tag = if s.products_upserted > 0 { "OK" } else { "ERR" };
                        let rid = s.region_id.as_deref().unwrap_or("none");
                        let err_part = s
                            .error
                            .as_deref()
                            .map(|e| format!(" | erro={e}"))
                            .unwrap_or_default();
                        println!(
                            "  [{tag}] [{}] {:<14} | cats={:>2} | reqs={:>3} | {:>4} SKUs | {:>5} ms | region={rid}{err_part}",
                            s.city_id,
                            s.store_name,
                            s.categories_scanned,
                            s.requests,
                            s.products_upserted,
                            s.duration_ms
                        );
                    }

                    let guard = db.lock().unwrap();
                    if let Ok(stats) = get_catalog_stats(&guard, Some(&db_path), city_opt) {
                        println!(
                            "\nCatalogo [{}]: {} SKUs ativos | {} EANs unicos | {} EANs em 2+ redes | DB {:.1} KB",
                            stats.city_id,
                            stats.available_products,
                            stats.distinct_eans,
                            stats.shared_eans_2_plus,
                            stats.db_size_bytes as f64 / 1024.0
                        );
                    }
                }
                Err(e) => {
                    eprintln!("Erro no crawl: {e}");
                    std::process::exit(1);
                }
            }
        }
        "cep-check" => {
            let city_id = flag_value(&args, "--city").unwrap_or("curitiba-pr");
            match check_city_ceps(city_id).await {
                Ok(rep) => {
                    println!("\n=== DIAGNOSTICO MULTI-CEP: {} ===", rep.city_name);
                    for s in rep.stores {
                        println!(
                            "\n* {} | region_varia={} | preco_varia={}",
                            s.store_name, s.region_varies_by_cep, s.price_varies_by_cep
                        );
                        for p in s.probes {
                            println!(
                                "   - {:<18} ({}) | region={} | sellers=[{}] | {} = {}",
                                p.neighborhood,
                                p.postal_code,
                                p.region_id.as_deref().unwrap_or("none"),
                                p.sellers.join(","),
                                p.sample_product.as_deref().unwrap_or("-"),
                                format_brl(p.sample_price_cents)
                            );
                        }
                    }
                }
                Err(e) => {
                    eprintln!("Erro no cep-check: {e}");
                    std::process::exit(1);
                }
            }
        }
        "compare" => {
            let city_id = flag_value(&args, "--city").unwrap_or("curitiba-pr");
            let mode = if flag_value(&args, "--mode") == Some("mesmo_ean") {
                CompareMode::MesmoEan
            } else {
                CompareMode::Equivalente
            };

            let mut items = Vec::new();
            let mut skip_next = false;
            for arg in args.iter().skip(1) {
                if skip_next {
                    skip_next = false;
                    continue;
                }
                if arg == "--mode" || arg == "--city" {
                    skip_next = true;
                    continue;
                }
                items.push(arg.clone());
            }

            if items.is_empty() {
                eprintln!(
                    "Uso: cesta-curitiba compare [--city curitiba-pr|campinas-sp] [--mode equivalente|mesmo_ean] \"arroz 5kg\" ..."
                );
                std::process::exit(1);
            }

            let mut guard = db.lock().unwrap();
            let result = match compare_basket(&mut guard, city_id, &items, mode, 1200, true) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("Erro ao comparar: {e}");
                    std::process::exit(1);
                }
            };

            let mode_label = match result.mode {
                CompareMode::Equivalente => "equivalente",
                CompareMode::MesmoEan => "mesmo_ean",
            };
            println!("\n=== RANKING CESTA [{city_id}] (modo: {mode_label}) ===");
            for (idx, r) in result.ranking.iter().enumerate() {
                let coupon_note = r
                    .sponsored_coupon
                    .as_ref()
                    .map(|c| {
                        format!(
                            " | [Patrocinado: {} -> {}]",
                            c.title,
                            format_brl(Some(r.effective_total_cents))
                        )
                    })
                    .unwrap_or_default();
                println!(
                    "#{} {:<15} | {:>10} | {}/{} itens ({}%){coupon_note}",
                    idx + 1,
                    r.store_name,
                    format_brl(Some(r.organic_total_cents)),
                    r.found_count,
                    r.total_items,
                    r.coverage_pct
                );
            }

            if let Some(sp) = &result.split_recommendation {
                let verdict = if sp.recommended {
                    format!(
                        "RECOMENDADO (economia liquida {})",
                        format_brl(Some(sp.net_savings_vs_best_single_cents))
                    )
                } else {
                    "NAO COMPENSA".to_string()
                };
                println!(
                    "\nDivisao 2 mercados ({} [{}] + {} [{}]): produtos {} + deslocamento {} = {} -> {verdict}",
                    sp.store_a_name,
                    sp.items_from_a,
                    sp.store_b_name,
                    sp.items_from_b,
                    format_brl(Some(sp.goods_total_cents)),
                    format_brl(Some(sp.transport_cost_cents)),
                    format_brl(Some(sp.total_with_transport_cents))
                );
            }

            println!("\n=== ITENS ENCONTRADOS ===");
            for item in &result.items {
                let ean_str = item
                    .pinned_ean
                    .as_deref()
                    .map(|e| format!(" [EAN {e}]"))
                    .unwrap_or_default();
                println!("\n* {}x \"{}\"{ean_str}", item.quantity, item.query);
                for r in &result.ranking {
                    match item.offers_by_store.get(&r.store_id).and_then(|o| o.as_ref()) {
                        None => println!("   - {:<14}: indisponivel", r.store_name),
                        Some(offer) => {
                            let mark = if item.cheapest_store_id.as_deref() == Some(&r.store_id) {
                                " <-- MENOR"
                            } else {
                                ""
                            };
                            println!(
                                "   - {:<14}: {:>9} | {}{mark}",
                                r.store_name,
                                format_brl(Some(offer.line_total_cents)),
                                offer.raw_name
                            );
                        }
                    }
                }
            }
        }
        "stats" => {
            let city_id = flag_value(&args, "--city").unwrap_or("curitiba-pr");
            let guard = db.lock().unwrap();
            let stats = get_catalog_stats(&guard, Some(&db_path), Some(city_id)).unwrap();
            let insights = get_b2b_insights(&guard, city_id).unwrap();
            let out = serde_json::json!({ "stats": stats, "insights": insights });
            println!("{}", serde_json::to_string_pretty(&out).unwrap());
        }
        "serve" => {
            let port = flag_value(&args, "--port")
                .and_then(|s| s.parse::<u16>().ok())
                .or_else(|| std::env::var("PORT").ok().and_then(|s| s.parse::<u16>().ok()))
                .unwrap_or(3456);
            let schedule_hour = flag_value(&args, "--schedule-hour")
                .and_then(|s| s.parse::<u32>().ok());

            if let Err(e) = start_server(db, db_path, port, schedule_hour).await {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
        "sync-all" => {
            let city_arg = flag_value(&args, "--city").unwrap_or("all");
            let city_opt = if city_arg == "all" { None } else { Some(city_arg) };
            let max_pages = flag_value(&args, "--max-pages")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(3)
                .clamp(1, 10);
            println!("Executando sync-all [city={city_arg}, max_pages={max_pages}]...");
            match crawl_city(db.clone(), city_opt, CrawlMode::Hybrid, max_pages, None).await {
                Ok(r) => println!(
                    "Crawl: {} SKUs ({}/{} redes OK | {} ms | {:.2} MB RSS)",
                    r.products_upserted, r.stores_ok, r.stores.len(), r.duration_ms, r.peak_rss_mb
                ),
                Err(e) => eprintln!("Erro crawl: {e}"),
            }
            match sync_all_feeds(db.clone(), city_opt).await {
                Ok(f) => println!(
                    "Feeds: {}/{} fontes | {} unchanged | {} itens",
                    f.synced_ok, f.total_sources, f.skipped_unchanged, f.items_upserted
                ),
                Err(e) => eprintln!("Erro feeds: {e}"),
            }
            match sync_all_flyers(db.clone(), city_opt).await {
                Ok(y) => println!(
                    "Encartes IA (configured={}): {} fontes | {} itens",
                    y.llm_status.configured, y.total_sources, y.items_extracted
                ),
                Err(e) => eprintln!("Erro encartes: {e}"),
            }
        }
        "feed-add" => {
            let city_id = flag_value(&args, "--city").unwrap_or("curitiba-pr");
            let Some(store_name) = flag_value(&args, "--store") else {
                eprintln!("Uso: cesta-curitiba feed-add --city <id> --store <nome> --url <url> [--format auto|google_xml|csv]");
                std::process::exit(1);
            };
            let Some(url) = flag_value(&args, "--url") else {
                eprintln!("Faltou --url");
                std::process::exit(1);
            };
            let format = flag_value(&args, "--format").unwrap_or("auto");
            let (store_id, canonical_name) = match_physical_store(city_id, store_name);
            let feed_id = format!(
                "feed-{}",
                &sha256_hex(format!("{city_id}|{store_id}|{url}").as_bytes())[..10]
            );
            let guard = db.lock().unwrap();
            upsert_feed_source(&guard, &feed_id, city_id, &store_id, &canonical_name, url, format)
                .unwrap();
            println!("Feed cadastrado: id={feed_id} store={canonical_name} ({store_id}) url={url}");
        }
        "feed-sync" => {
            let city_arg = flag_value(&args, "--city").unwrap_or("all");
            let city_opt = if city_arg == "all" { None } else { Some(city_arg) };
            match sync_all_feeds(db.clone(), city_opt).await {
                Ok(rep) => println!("{}", serde_json::to_string_pretty(&rep).unwrap()),
                Err(e) => {
                    eprintln!("Erro feed-sync: {e}");
                    std::process::exit(1);
                }
            }
        }
        "flyer-add" => {
            let city_id = flag_value(&args, "--city").unwrap_or("curitiba-pr");
            let Some(store_name) = flag_value(&args, "--store") else {
                eprintln!("Uso: cesta-curitiba flyer-add --city <id> --store <nome> --url <url>");
                std::process::exit(1);
            };
            let Some(url) = flag_value(&args, "--url") else {
                eprintln!("Faltou --url");
                std::process::exit(1);
            };
            let (store_id, canonical_name) = match_physical_store(city_id, store_name);
            let flyer_id = format!(
                "flyer-{}",
                &sha256_hex(format!("{city_id}|{store_id}|{url}").as_bytes())[..10]
            );
            let guard = db.lock().unwrap();
            upsert_flyer_source(&guard, &flyer_id, city_id, &store_id, &canonical_name, url)
                .unwrap();
            println!("Fonte de encarte cadastrada: id={flyer_id} store={canonical_name} ({store_id}) url={url}");
        }
        "flyer-sync" => {
            let city_arg = flag_value(&args, "--city").unwrap_or("all");
            let city_opt = if city_arg == "all" { None } else { Some(city_arg) };
            match sync_all_flyers(db.clone(), city_opt).await {
                Ok(rep) => println!("{}", serde_json::to_string_pretty(&rep).unwrap()),
                Err(e) => {
                    eprintln!("Erro flyer-sync: {e}");
                    std::process::exit(1);
                }
            }
        }
        _ => {
            println!(
                "Comandos disponiveis:
  cesta-curitiba crawl [--city curitiba-pr|campinas-sp|all] [--mode hybrid|deep|categories|queries] [--max-pages 3]
  cesta-curitiba sync-all [--city all|curitiba-pr|campinas-sp] [--max-pages 3]
  cesta-curitiba feed-add --city <id> --store <nome> --url <url> [--format auto|google_xml|csv]
  cesta-curitiba feed-sync [--city all|curitiba-pr|campinas-sp]
  cesta-curitiba flyer-add --city <id> --store <nome> --url <url>
  cesta-curitiba flyer-sync [--city all|curitiba-pr|campinas-sp]
  cesta-curitiba cep-check [--city curitiba-pr|campinas-sp]
  cesta-curitiba compare [--city curitiba-pr|campinas-sp] [--mode equivalente|mesmo_ean] \"arroz 5kg\" ...
  cesta-curitiba stats [--city curitiba-pr|campinas-sp]
  cesta-curitiba serve [--port 3456] [--schedule-hour 5]"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{
        get_spending_summary, insert_price_report, open_memory_db, seed_stores_and_coupons,
        upsert_products_batch, ProductUpsertInput,
    };
    use crate::nfce::{
        decode_nfce_qr_url, has_captcha_gate, import_receipt_into_db, parse_nfce_xml,
        parse_receipt_text,
    };
    use crate::normalizer::{
        compute_price_per_base_unit, extract_pack_info, has_excluded_trap, normalize_text,
        validate_ean, PackUnit,
    };
    use crate::optimizer::parse_basket_line;
    use crate::collector::{normalize_tenda_product, TendaProduct};
    use crate::stores::{is_grocery_category, match_physical_store, ALL_STORES};

    fn make_prod(
        store_id: &str,
        external_id: &str,
        ean: Option<&str>,
        raw_name: &str,
        price_cents: i64,
    ) -> ProductUpsertInput {
        let pack = extract_pack_info(raw_name);
        let per_base = compute_price_per_base_unit(price_cents, pack);
        ProductUpsertInput {
            store_id: store_id.to_string(),
            external_id: external_id.to_string(),
            ean: ean.map(ToString::to_string),
            raw_name: raw_name.to_string(),
            normalized_name: normalize_text(raw_name),
            brand: None,
            category: None,
            pack_qty: pack.map(|p| p.qty),
            pack_unit: pack.map(|p| p.unit.as_str().to_string()),
            price_cents,
            list_price_cents: Some(price_cents),
            price_per_base_unit: per_base.map(|u| u.value),
            base_unit_label: per_base.map(|u| u.label.to_string()),
            available: true,
            image_url: None,
            product_url: None,
            source: "test".to_string(),
            updated_at: "2026-12-03T12:00:00.000Z".to_string(),
        }
    }

    #[test]
    fn test_pack_extraction_and_whatsapp_lines() {
        let p1 = extract_pack_info("Arroz Branco Tio Joao Tipo 1 5kg").unwrap();
        assert_eq!(p1.qty, 5000.0);
        assert_eq!(p1.unit, PackUnit::G);
        let u1 = compute_price_per_base_unit(2990, Some(p1)).unwrap();
        assert_eq!(u1.value, 5.98);
        assert_eq!(u1.label, "R$/kg");

        let wa1 = parse_basket_line("- 2x leite integral 1l").unwrap();
        assert_eq!(wa1.quantity, 2);
        assert_eq!(wa1.query, "leite integral 1l");

        let wa2 = parse_basket_line("1. ✅ arroz 5kg").unwrap();
        assert_eq!(wa2.quantity, 1);
        assert_eq!(wa2.query, "arroz 5kg");

        assert!(is_grocery_category("Mercearia e Alimentos"));
        assert!(is_grocery_category("Limpeza"));
        assert!(!is_grocery_category("Automotivo"));
        assert!(!is_grocery_category("Cama, Mesa e Banho"));
    }

    #[test]
    fn test_ean_and_traps() {
        assert_eq!(validate_ean(Some("7893500020158")).as_deref(), Some("7893500020158"));
        assert_eq!(validate_ean(Some("0000000000000")), None);
        assert_eq!(validate_ean(Some("123")), None);

        assert!(has_excluded_trap(
            "arroz 5kg",
            "racao seca purina dog chow carne frango e arroz 2,5kg",
            ""
        ));
        assert!(has_excluded_trap("leite integral 1l", "doce de leite mimosa 400g", ""));
        assert!(!has_excluded_trap("leite integral 1l", "leite uht integral lider 1l", ""));
        assert!(!has_excluded_trap(
            "cafe 500g",
            "cafe bulnez tradicional 500g",
            "Mercearia > Cafés, chás e achocolatados > Café torrado e moído"
        ));
        assert!(has_excluded_trap(
            "cafe 500g",
            "achocolatado em po",
            "Mercearia > Cafés, chás e achocolatados > Achocolatado em pó"
        ));
    }

    #[test]
    fn test_multi_city_isolation_and_b2b_reports() {
        let mut conn = open_memory_db().unwrap();
        seed_stores_and_coupons(&mut conn, ALL_STORES).unwrap();

        upsert_products_batch(
            &mut conn,
            &[
                make_prod("cwb-muffato", "m1", Some("7893500020158"), "Arroz Branco Tio João 5kg", 3190),
                make_prod("cwb-festval", "f1", Some("7893500020158"), "Arroz Branco Tio João 5kg", 3990),
                make_prod("cpq-savegnago", "s1", Some("7893500020158"), "Arroz Branco Tio João 5kg", 2990),
            ],
        )
        .unwrap();

        let cwb_stats = get_catalog_stats(&conn, None, Some("curitiba-pr")).unwrap();
        assert_eq!(cwb_stats.available_products, 2);

        let cpq_stats = get_catalog_stats(&conn, None, Some("campinas-sp")).unwrap();
        assert_eq!(cpq_stats.available_products, 1);

        insert_price_report(
            &conn,
            "campinas-sp",
            "cpq-savegnago",
            "Arroz Branco Tio João 5kg",
            2990,
            3290,
            Some("Oferta acabou"),
            "2026-12-03T13:00:00Z",
        )
        .unwrap();

        let cpq_b2b = get_b2b_insights(&conn, "campinas-sp").unwrap();
        assert_eq!(cpq_b2b.price_reports_count, 1);

        let cwb_cmp = compare_basket(
            &mut conn,
            "curitiba-pr",
            &["arroz 5kg".to_string()],
            CompareMode::Equivalente,
            1200,
            true,
        )
        .unwrap();
        assert_eq!(cwb_cmp.best_single_store.unwrap().store_id, "cwb-muffato");
    }

    #[test]
    fn test_nfce_decode_xml_text_captcha_and_import() {
        let meta = decode_nfce_qr_url(
            "https://www.fazenda.pr.gov.br/nfce/qrcode?p=41261276189406000124650010000123451000123456|2|1|1|ABC",
        )
        .unwrap();
        assert_eq!(meta.uf, "PR");
        assert_eq!(meta.cnpj, "76189406000124");
        assert_eq!(meta.model, "65");

        assert!(has_captcha_gate("<div class=\"g-recaptcha\"></div>"));
        assert!(!has_captcha_gate("<html><body>Cupom fiscal valido</body></html>"));

        let xml = r#"<nfeProc><NFe><infNFe>
          <emit><CNPJ>76189406000124</CNPJ><xNome>Condor Super Center</xNome></emit>
          <det nItem="1"><prod><cEAN>7893500020158</cEAN><xProd>ARROZ TIO JOAO 5KG</xProd><qCom>1.00</qCom><vUnCom>34.90</vUnCom><vProd>34.90</vProd></prod></det>
          <total><ICMSTot><vNF>34.90</vNF></ICMSTot></total>
        </infNFe></NFe></nfeProc>"#;

        let parsed_xml = parse_nfce_xml(xml).unwrap();
        assert_eq!(parsed_xml.store_name, "Condor Super Center");
        assert_eq!(parsed_xml.total_cents, 3490);
        assert_eq!(parsed_xml.items[0].ean.as_deref(), Some("7893500020158"));

        let parsed_txt = parse_receipt_text("ARROZ 5KG | 1 | 34.90\n2x LEITE 1L 9.98", Some("Jacomar")).unwrap();
        assert_eq!(parsed_txt.store_name, "Jacomar");
        assert_eq!(parsed_txt.items.len(), 2);

        let mut conn = open_memory_db().unwrap();
        seed_stores_and_coupons(&mut conn, ALL_STORES).unwrap();
        upsert_products_batch(
            &mut conn,
            &[make_prod("cwb-muffato", "m1", Some("7893500020158"), "Arroz Branco Tio Joao 5kg", 2990)],
        )
        .unwrap();

        let res = import_receipt_into_db(&mut conn, "curitiba-pr", parsed_xml, "xml_upload").unwrap();
        assert_eq!(res.status, "imported");
        assert_eq!(res.potential_savings_cents, 500);
        assert_eq!(res.published_store_id.as_deref(), Some("cwb-condor"));
        assert_eq!(res.published_items_count, 1);

        let cmp = compare_basket(
            &mut conn,
            "curitiba-pr",
            &["arroz 5kg".to_string()],
            CompareMode::Equivalente,
            1200,
            false,
        )
        .unwrap();
        assert!(cmp.ranking.iter().any(|r| r.store_id == "cwb-condor" && r.found_count == 1));

        let summary = get_spending_summary(&conn, "curitiba-pr").unwrap();
        assert_eq!(summary.receipt_count, 1);
        assert_eq!(summary.total_spent_cents, 3490);
    }

    #[test]
    fn test_match_physical_store_and_tenda_adapter() {
        assert_eq!(
            match_physical_store("curitiba-pr", "Condor Super Center Agua Verde"),
            ("cwb-condor".to_string(), "Condor".to_string())
        );
        assert_eq!(
            match_physical_store("campinas-sp", "Dalben Supermercados Taquaral"),
            ("cpq-dalben".to_string(), "Dalben Supermercados".to_string())
        );

        let json = r#"{
          "id": 4456,
          "sku": "000000000000952303-UN",
          "barcode": "7898910194697",
          "name": "Arroz Tipo 1 Select 5Kg",
          "brand": "Select",
          "price": 16.89,
          "availability": "in_stock",
          "totalStock": 500,
          "url": "https://tendaatacado.com.br/produto/arroz-tipo-1-select-5kg-14830"
        }"#;
        let parsed: TendaProduct = serde_json::from_str(json).unwrap();
        let prod = normalize_tenda_product("cpq-tenda", parsed, "2026-12-03T12:00:00Z").unwrap();
        assert_eq!(prod.price_cents, 1689);
        assert_eq!(prod.ean.as_deref(), Some("7898910194697"));
        assert_eq!(prod.source, "tenda_api");
    }

    #[test]
    fn test_html_adapters_and_feeds_and_flyers() {
        let jac_html = r#"
          <div class="box">
            <span class="categoria">Mercearia </span>
            <h4>Arroz Parboilizado Sítio Cercado 5Kg</h4>
            <p class="v-2">R$<span class="span-1">17,90</span></p>
          </div>"#;
        let jac_items = crate::collector::parse_jacomar_ofertas_html("cwb-jacomar", jac_html, "2026-12-03T12:00:00Z");
        assert_eq!(jac_items.len(), 1);
        assert_eq!(jac_items[0].price_cents, 1790);
        assert_eq!(jac_items[0].pack_qty, Some(5000.0));

        let higa_html = r#"
          <div class="card">
            <h3 class="mb-2 h6 text-muted fw-bold ">Azeite de Oliva BORGES Extra Virgem 500ml</h3>
            <span class="fw-bolder fs-5"> R$ 25,98 </span>
          </div>"#;
        let higa_items = crate::collector::parse_higa_ofertas_html("cpq-higa", higa_html, "2026-12-03T12:00:00Z");
        assert_eq!(higa_items.len(), 1);
        assert_eq!(higa_items[0].price_cents, 2598);

        let tauste_html = r#"
          <strong class="product-item-name">
            <a title="Batata" href="https://tauste.com.br/campinas/batata.html" class="product-item-link">Arroz Camil 5kg</a>
          </strong>
          <div class="price-box" data-product-id="132871" data-price-amount="24.5"></div>"#;
        let tauste_items = crate::collector::parse_tauste_magento_html("cpq-tauste", tauste_html, "2026-12-03T12:00:00Z");
        assert_eq!(tauste_items.len(), 1);
        assert_eq!(tauste_items[0].price_cents, 2450);

        let xml = r#"<rss><channel>
          <item>
            <g:id>cf-1</g:id>
            <g:title><![CDATA[Arroz Branco Tio Joao 5kg]]></g:title>
            <g:price>34.90 BRL</g:price>
            <g:sale_price>28.90 BRL</g:sale_price>
            <g:gtin>7893500020158</g:gtin>
            <g:brand>Tio Joao</g:brand>
            <g:availability>in stock</g:availability>
          </item>
          <item>
            <g:id>cf-2</g:id>
            <g:title>Cafe Sem Estoque 500g</g:title>
            <g:price>19.90 BRL</g:price>
            <g:availability>out of stock</g:availability>
          </item>
        </channel></rss>"#;
        let xml_items = crate::feeds::parse_google_shopping_xml("cwb-carrefour", xml, "2026-12-03T12:00:00Z");
        assert_eq!(xml_items.len(), 1);
        assert_eq!(xml_items[0].price_cents, 2890);
        assert_eq!(xml_items[0].ean.as_deref(), Some("7893500020158"));

        let csv = "aw_product_id;product_name;search_price;ean;brand_name;in_stock\n101;\"Leite Integral Italac, 1L\";4,79;7898080640611;Italac;1\n";
        let csv_items = crate::feeds::parse_affiliate_csv("cpq-carrefour", csv, "2026-12-03T12:00:00Z");
        assert_eq!(csv_items.len(), 1);
        assert_eq!(csv_items[0].price_cents, 479);

        let llm_raw = "```json\n{\"items\":[{\"name\":\"Feijao Preto 1kg\",\"brand\":\"Camil\",\"ean\":null,\"price_reais\":6.89,\"category\":\"Mercearia\"}]}\n```";
        let flyer_items = crate::flyers::parse_llm_flyer_json(llm_raw).unwrap();
        assert_eq!(flyer_items.len(), 1);
        assert_eq!(flyer_items[0].price_reais, 6.89);

        let links = crate::flyers::discover_flyer_links_from_html(
            "https://www.exemplo.com.br/ofertas",
            r#"<a href="/files/encarte-semana.pdf">Baixar</a><img src="/img/logo.png"><img src="/img/tabloide-pg1.webp">"#,
        );
        assert_eq!(links.len(), 2);
    }

    #[tokio::test]
    async fn test_feed_sync_file_delta_and_compare() {
        let tmp_dir = std::env::temp_dir();
        let xml_path = tmp_dir.join("cesta-test-carrefour-feed.xml");
        let xml = r#"<rss><channel><item>
          <g:id>cwb-cf-arroz</g:id>
          <g:title>Arroz Branco Tio Joao 5kg</g:title>
          <g:price>27.50 BRL</g:price>
          <g:gtin>7893500020158</g:gtin>
          <g:availability>in stock</g:availability>
        </item></channel></rss>"#;
        std::fs::write(&xml_path, xml).unwrap();
        let file_url = format!("file:///{}", xml_path.to_string_lossy().replace('\\', "/"));

        let conn = open_memory_db().unwrap();
        upsert_feed_source(
            &conn,
            "feed-test-cf",
            "curitiba-pr",
            "cwb-carrefour",
            "Carrefour",
            &file_url,
            "google_xml",
        )
        .unwrap();
        let db = Arc::new(Mutex::new(conn));

        let rep1 = sync_all_feeds(db.clone(), Some("curitiba-pr")).await.unwrap();
        assert_eq!(rep1.synced_ok, 1);
        assert_eq!(rep1.items_upserted, 1);

        // Segunda chamada com mesmo conteudo pula por SHA-256 identico
        let rep2 = sync_all_feeds(db.clone(), Some("curitiba-pr")).await.unwrap();
        assert_eq!(rep2.skipped_unchanged, 1);
        assert_eq!(rep2.items_upserted, 0);

        // Carrefour aparece no comparador de Curitiba
        let mut guard = db.lock().unwrap();
        let cmp = compare_basket(
            &mut guard,
            "curitiba-pr",
            &["arroz 5kg".to_string()],
            CompareMode::Equivalente,
            1200,
            false,
        )
        .unwrap();
        assert!(cmp.ranking.iter().any(|r| r.store_id == "cwb-carrefour" && r.organic_total_cents == 2750));
        let _ = std::fs::remove_file(&xml_path);
    }

    #[test]
    fn test_suggest_products() {
        let mut conn = open_memory_db().unwrap();
        seed_stores_and_coupons(&mut conn, ALL_STORES).unwrap();
        upsert_products_batch(
            &mut conn,
            &[
                make_prod("cwb-muffato", "s1", Some("7893500020158"), "Arroz Branco Tio João 5kg", 2890),
                make_prod("cwb-festval", "s2", Some("7893500020158"), "Arroz Branco Tio João 5kg", 3190),
                make_prod("cwb-festval", "s3", None, "Café Torrado 500g", 1890),
                make_prod("cpq-savegnago", "s4", None, "Arroz Integral 1kg", 950),
            ],
        )
        .unwrap();

        let res = crate::db::suggest_products(&conn, "curitiba-pr", "arr", 6).unwrap();
        assert_eq!(res.len(), 1);
        assert_eq!(res[0].min_price_cents, 2890);
        assert_eq!(res[0].store_count, 2);

        // Acento e pontuação não quebram o FTS5
        let res_caf = crate::db::suggest_products(&conn, "curitiba-pr", "Café! (500g)", 6).unwrap();
        assert_eq!(res_caf.len(), 1);
    }

    #[test]
    fn test_gpa_product_normalization() {
        let json = r#"{
          "id": 41329,
          "sku": "123456",
          "name": "Arroz Agulhinha Tipo 1 CAMIL Pacote 5kg",
          "brand": "CAMIL",
          "price": 32.99,
          "stock": true,
          "urlDetails": "/produto/41329/arroz-agulhinha-tipo-1-camil-pacote-5kg",
          "productImages": ["/img/123.png"]
        }"#;
        let parsed: crate::collector::GpaProduct = serde_json::from_str(json).unwrap();
        let prod =
            crate::collector::normalize_gpa_product("cwb-paodeacucar", parsed, "2026-12-03T18:00:00Z")
                .unwrap();
        assert_eq!(prod.price_cents, 3299);
        assert_eq!(prod.external_id, "gpa-123456");
        assert_eq!(prod.source, "gpa_api");
        assert_eq!(
            prod.product_url.as_deref(),
            Some("https://www.paodeacucar.com/produto/41329/arroz-agulhinha-tipo-1-camil-pacote-5kg")
        );
    }

    #[tokio::test]
    async fn test_gzip_awin_and_lomadee_feeds() {
        use flate2::write::GzEncoder;
        use flate2::Compression;
        use std::io::Write;

        let csv_awin = "aw_product_id,product_name,search_price,rrp_price,ean,brand_name,in_stock,aw_deep_link\n9001,\"Feijao Carioca Kicaldo 1kg\",6.49,8.99,7896006711117,Kicaldo,1,https://www.awin1.com/cread.php?p=1\n";
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(csv_awin.as_bytes()).unwrap();
        let gz_bytes = enc.finish().unwrap();

        let plain = crate::feeds::maybe_gunzip(&gz_bytes).unwrap();
        assert_eq!(String::from_utf8(plain).unwrap(), csv_awin);

        let lomadee_csv = "codigo;nome;preco_de;preco_por;codigo_barras;marca;disponivel;link_afiliado\n77;\"Oleo de Soja Soya 900ml\";7,99;6,19;7891107000129;Soya;1;https://redir.lomadee.com/v2/abc\n";
        let lom_items = crate::feeds::parse_affiliate_csv("cpq-carrefour", lomadee_csv, "2026-12-03T18:00:00Z");
        assert_eq!(lom_items.len(), 1);
        assert_eq!(lom_items[0].price_cents, 619);
        assert_eq!(lom_items[0].ean.as_deref(), Some("7891107000129"));
        assert_eq!(lom_items[0].product_url.as_deref(), Some("https://redir.lomadee.com/v2/abc"));

        let tmp_gz = std::env::temp_dir().join("cesta-test-awin-carrefour.csv.gz");
        std::fs::write(&tmp_gz, &gz_bytes).unwrap();
        let file_url = format!("file:///{}", tmp_gz.to_string_lossy().replace('\\', "/"));

        let conn = open_memory_db().unwrap();
        upsert_feed_source(
            &conn,
            "feed-awin-gz",
            "campinas-sp",
            "cpq-carrefour",
            "Carrefour",
            &file_url,
            "csv",
        )
        .unwrap();
        let db = Arc::new(Mutex::new(conn));
        let rep = sync_all_feeds(db, Some("campinas-sp")).await.unwrap();
        assert_eq!(rep.synced_ok, 1);
        assert_eq!(rep.items_upserted, 1);
        let _ = std::fs::remove_file(&tmp_gz);
    }

    #[test]
    fn test_crawl_mode_deep_and_on_demand_cache() {
        assert_eq!(CrawlMode::from_str("deep"), CrawlMode::Deep);
        assert_eq!(CrawlMode::Deep.as_str(), "deep");

        let mut cache = std::collections::HashMap::new();
        let t0 = chrono::Utc::now();
        assert!(crate::server::check_and_mark_on_demand(&mut cache, "curitiba-pr", "Farinha de Amendoa", t0));
        // Mesma busca normalizada dentro de 6h deve respeitar o cache
        assert!(!crate::server::check_and_mark_on_demand(
            &mut cache,
            "curitiba-pr",
            "farinha de amêndoa",
            t0 + chrono::Duration::minutes(30)
        ));
        // Em outra cidade permite busca separada
        assert!(crate::server::check_and_mark_on_demand(&mut cache, "campinas-sp", "Farinha de Amendoa", t0));
        // Apos 6h expira e permite atualizar
        assert!(crate::server::check_and_mark_on_demand(
            &mut cache,
            "curitiba-pr",
            "Farinha de Amendoa",
            t0 + chrono::Duration::hours(6) + chrono::Duration::seconds(1)
        ));
    }

    #[test]
    fn test_assistant_resolution_and_learning_loop() {
        let mut conn = open_memory_db().unwrap();
        seed_stores_and_coupons(&mut conn, ALL_STORES).unwrap();

        upsert_products_batch(
            &mut conn,
            &[
                // Camil 5kg aparece em 2 lojas -> deve vencer inicialmente como "Mais popular"
                make_prod("cwb-muffato", "m1", Some("7896006711117"), "Arroz Branco Camil 5kg", 2690),
                make_prod("cwb-festval", "f1", Some("7896006711117"), "Arroz Branco Camil 5kg", 2890),
                // Tio Joao 5kg aparece em 1 loja
                make_prod("cwb-angeloni", "a1", Some("7893500020158"), "Arroz Branco Tio João 5kg", 2990),
                // Cafe
                make_prod("cwb-muffato", "m2", Some("7891000010011"), "Café Torrado Melitta 500g", 1990),
                make_prod("cwb-festval", "f2", Some("7891000010011"), "Café Torrado Melitta 500g", 2150),
            ],
        )
        .unwrap();

        let (summary, intents) = crate::assistant::interpret_prompt_local("arroz e cafe");
        assert_eq!(intents.len(), 2);

        let plan1 = crate::assistant::resolve_smart_basket_sync(
            &conn,
            "curitiba-pr",
            "user-test-1",
            summary.clone(),
            "smart_local".to_string(),
            None,
            intents.clone(),
            Vec::new(),
        )
        .unwrap();
        let arroz1 = plan1.items[0].chosen.as_ref().unwrap();
        assert_eq!(arroz1.raw_name, "Arroz Branco Camil 5kg");
        assert_eq!(arroz1.reason_badge, "Mais popular");
        assert!(!plan1.items[0].learned_applied);
        assert!(!plan1.items[0].alternatives.is_empty());

        // Usuario troca para Tio Joao 5kg -> feedback positivo evolutivo
        crate::db::record_preference_feedback(
            &conn,
            "user-test-1",
            "curitiba-pr",
            &plan1.items[0].intent_key,
            "swap",
            Some(&arroz1.raw_name),
            "Arroz Branco Tio João 5kg",
            Some("Tio João"),
            Some("5kg"),
            Some("7893500020158"),
            "2026-12-03T20:00:00Z",
        )
        .unwrap();

        let plan2 = crate::assistant::resolve_smart_basket_sync(
            &conn,
            "curitiba-pr",
            "user-test-1",
            summary,
            "smart_local".to_string(),
            None,
            intents,
            Vec::new(),
        )
        .unwrap();
        assert_eq!(plan2.learned_preferences_count, 1);
        let arroz2 = plan2.items[0].chosen.as_ref().unwrap();
        assert_eq!(arroz2.raw_name, "Arroz Branco Tio João 5kg");
        assert_eq!(arroz2.reason_badge, "Sua escolha habitual");
        assert!(plan2.items[0].learned_applied);
    }

    #[test]
    fn test_clarifications_triggered_and_suppressed_after_learning() {
        let mut conn = open_memory_db().unwrap();
        seed_stores_and_coupons(&mut conn, ALL_STORES).unwrap();
        upsert_products_batch(
            &mut conn,
            &[
                make_prod("cwb-muffato", "b1", None, "Banana Prata 1kg", 699),
                make_prod("cwb-festval", "b2", None, "Banana Prata 1kg", 799),
                make_prod("cwb-angeloni", "b3", None, "Banana Nanica 1kg", 549),
            ],
        )
        .unwrap();

        let (summary, intents) = crate::assistant::interpret_prompt_local("banana");
        let prefs0 = crate::db::list_user_preferences(&conn, "usr-clarify").unwrap();
        let clars0 = crate::assistant::detect_local_clarifications("banana", &intents, &prefs0);
        assert_eq!(clars0.len(), 1);
        assert_eq!(clars0[0].intent_key, "banana");
        assert!(!clars0[0].quick_options.is_empty());

        let plan0 = crate::assistant::resolve_smart_basket_sync(
            &conn,
            "curitiba-pr",
            "usr-clarify",
            summary.clone(),
            "smart_local".to_string(),
            None,
            intents.clone(),
            clars0,
        )
        .unwrap();
        assert_eq!(plan0.clarifications[0].suggested_default, "Banana Prata 1kg");

        // Apos usuario escolher Banana Nanica 1kg, nao deve mais perguntar nas proximas vezes
        crate::db::record_preference_feedback(
            &conn,
            "usr-clarify",
            "curitiba-pr",
            "banana",
            "swap",
            Some("Banana Prata 1kg"),
            "Banana Nanica 1kg",
            None,
            Some("1kg"),
            None,
            "2026-12-03T20:35:00Z",
        )
        .unwrap();
        let prefs1 = crate::db::list_user_preferences(&conn, "usr-clarify").unwrap();
        let clars1 = crate::assistant::detect_local_clarifications("banana", &intents, &prefs1);
        assert!(clars1.is_empty());
    }

    #[test]
    fn test_parse_llm_plan_with_clarifications() {
        let raw = r#"{
          "summary": "Encontrei a banana mais popular e tenho uma pergunta rapida.",
          "items": [
            {"intent":"banana","searchQuery":"Banana Prata 1kg","quantity":1,"preferredBrand":null,"preferredPack":"1kg"}
          ],
          "clarifications": [
            {
              "intentKey": "banana",
              "question": "Qual tipo de banana e quantidade voce prefere?",
              "suggestedDefault": "Banana Prata 1kg",
              "quickOptions": ["Banana Prata 1kg", "Banana Nanica 1kg"]
            }
          ]
        }"#;
        let parsed = crate::assistant::parse_llm_plan_json(raw).unwrap();
        assert_eq!(parsed.items.unwrap().len(), 1);
        let clars = parsed.clarifications.unwrap();
        assert_eq!(clars.len(), 1);
        assert_eq!(clars[0].intent_key, "banana");
        assert_eq!(clars[0].quick_options.len(), 2);
    }

    #[test]
    fn test_swapped_brand_falls_back_to_equivalent_in_other_stores() {
        let mut conn = open_memory_db().unwrap();
        seed_stores_and_coupons(&mut conn, ALL_STORES).unwrap();
        upsert_products_batch(
            &mut conn,
            &[
                make_prod("cwb-muffato", "c1", Some("7891000100103"), "Café Torrado e Moído Extraforte Melitta Caixa 500g", 2499),
                make_prod("cwb-angeloni", "c2", Some("7891000200202"), "Café Três Corações Tradicional 500g", 2299),
                make_prod("cwb-festval", "c3", Some("7891000300301"), "Bebida Láctea UHT Latte com Café Nescafé 270ml", 879),
            ],
        )
        .unwrap();

        let specs = vec![crate::optimizer::CompareItemSpec {
            raw: "Café Torrado e Moído Extraforte Melitta Caixa 500g".to_string(),
            query: "Café Torrado e Moído Extraforte Melitta Caixa 500g".to_string(),
            fallback_query: Some("cafe 500g".to_string()),
            display_label: Some("Café 500g".to_string()),
            quantity: 2,
        }];

        let res = crate::optimizer::compare_basket_specs(
            &mut conn,
            "curitiba-pr",
            &specs,
            CompareMode::Equivalente,
            1200,
            false,
        )
        .unwrap();

        let item = &res.items[0];
        let muffato = item.offers_by_store["cwb-muffato"].as_ref().unwrap();
        assert_eq!(muffato.raw_name, "Café Torrado e Moído Extraforte Melitta Caixa 500g");
        assert!(!muffato.is_equivalent_fallback);

        let angeloni = item.offers_by_store["cwb-angeloni"].as_ref().unwrap();
        assert_eq!(angeloni.raw_name, "Café Três Corações Tradicional 500g");
        assert!(angeloni.is_equivalent_fallback);
        assert_eq!(angeloni.line_total_cents, 4598);

        // Nao deve cair em armadilha de bebida lactea de cafe
        assert!(item.offers_by_store["cwb-festval"].is_none());
    }

    #[test]
    fn test_synonyms_units_and_relaxed_modifiers_match_across_stores() {
        let mut conn = open_memory_db().unwrap();
        seed_stores_and_coupons(&mut conn, ALL_STORES).unwrap();
        upsert_products_batch(
            &mut conn,
            &[
                make_prod("cwb-muffato", "q1", None, "Queijo Muçarela Tirolez Fatiado 150g", 999),
                make_prod("cwb-muffato", "q2", None, "Pizza Sadia Mussarela 460g", 1899),
                make_prod("cwb-muffato", "p1", None, "Papel Higiênico Folha Dupla com 12 Unidades", 1799),
                make_prod("cwb-angeloni", "p2", None, "Papel Higiênico Neve Leve 24 Pague 21 Unidades", 3499),
                make_prod("cwb-festval", "a1", None, "Arroz Prato Fino Tipo I 5kg", 2999),
                make_prod("cwb-festval", "a2", None, "Meu Menu Perdigão Stogonoff com Arroz Branco 300g", 1339),
                make_prod("cwb-angeloni", "b1", None, "Banana Branca Kg", 799),
            ],
        )
        .unwrap();

        let lines = vec![
            "Queijo mussarela".to_string(),
            "Papel higiênico 12 rolos".to_string(),
            "Arroz branco 5kg".to_string(),
            "Banana Prata 1kg".to_string(),
        ];

        let res = compare_basket(
            &mut conn,
            "curitiba-pr",
            &lines,
            CompareMode::Equivalente,
            1200,
            false,
        )
        .unwrap();

        let q_muf = res.items[0].offers_by_store["cwb-muffato"].as_ref().unwrap();
        assert_eq!(q_muf.raw_name, "Queijo Muçarela Tirolez Fatiado 150g");

        let p_muf = res.items[1].offers_by_store["cwb-muffato"].as_ref().unwrap();
        assert_eq!(p_muf.raw_name, "Papel Higiênico Folha Dupla com 12 Unidades");
        let p_ang = res.items[1].offers_by_store["cwb-angeloni"].as_ref().unwrap();
        assert_eq!(p_ang.raw_name, "Papel Higiênico Neve Leve 24 Pague 21 Unidades");

        let a_fes = res.items[2].offers_by_store["cwb-festval"].as_ref().unwrap();
        assert_eq!(a_fes.raw_name, "Arroz Prato Fino Tipo I 5kg");

        let b_ang = res.items[3].offers_by_store["cwb-angeloni"].as_ref().unwrap();
        assert_eq!(b_ang.raw_name, "Banana Branca Kg");
        assert_eq!(
            crate::normalizer::extract_pack_info("Banana Branca Kg"),
            Some(crate::normalizer::PackInfo {
                qty: 1000.0,
                unit: crate::normalizer::PackUnit::G,
            })
        );
    }

    #[test]
    fn test_mesmo_ean_fills_missing_stores_with_similar_and_alternatives() {
        let mut conn = open_memory_db().unwrap();
        seed_stores_and_coupons(&mut conn, ALL_STORES).unwrap();
        upsert_products_batch(
            &mut conn,
            &[
                make_prod("cwb-muffato", "m1", Some("7893500000111"), "Arroz Camil Branco 5kg", 2499),
                make_prod("cwb-festval", "f1", Some("7893500000111"), "Arroz Camil Tipo 1 5kg", 2799),
                make_prod("cwb-angeloni", "a1", Some("7893500000222"), "Arroz Prato Fino Branco 5kg", 2599),
                make_prod("cwb-angeloni", "a2", Some("7893500000333"), "Arroz Tio João Branco 5kg", 2999),
            ],
        )
        .unwrap();

        let res = compare_basket(
            &mut conn,
            "curitiba-pr",
            &["Arroz 5kg".to_string()],
            CompareMode::MesmoEan,
            1200,
            false,
        )
        .unwrap();

        let item = &res.items[0];
        let muffato = item.offers_by_store["cwb-muffato"].as_ref().unwrap();
        assert_eq!(muffato.match_kind, "exact");
        assert!(!muffato.is_equivalent_fallback);

        let festval = item.offers_by_store["cwb-festval"].as_ref().unwrap();
        assert_eq!(festval.match_kind, "exact");

        let angeloni = item.offers_by_store["cwb-angeloni"].as_ref().unwrap();
        assert_eq!(angeloni.raw_name, "Arroz Prato Fino Branco 5kg");
        assert_eq!(angeloni.match_kind, "similar");
        assert!(angeloni.is_equivalent_fallback);
        assert_eq!(angeloni.alternatives.len(), 1);
        assert_eq!(angeloni.alternatives[0].raw_name, "Arroz Tio João Branco 5kg");

        let r_ang = res.ranking.iter().find(|r| r.store_id == "cwb-angeloni").unwrap();
        assert_eq!(r_ang.found_count, 1);
        assert_eq!(r_ang.exact_count, 0);
        assert_eq!(r_ang.similar_count, 1);
    }

    #[test]
    fn test_similar_family_phrases_sabao_and_creme_dental() {
        let mut conn = open_memory_db().unwrap();
        seed_stores_and_coupons(&mut conn, ALL_STORES).unwrap();
        upsert_products_batch(
            &mut conn,
            &[
                make_prod("cwb-paodeacucar", "s1", None, "Lava Roupas em Pó OMO Lavagem Perfeita 1,6kg", 2890),
                make_prod("cwb-paodeacucar", "cd1", None, "Pasta de Dente Colgate Máxima Proteção 90g", 599),
            ],
        )
        .unwrap();

        let res = compare_basket(
            &mut conn,
            "curitiba-pr",
            &["Sabão em pó 1,6kg".to_string(), "Creme dental 90g".to_string()],
            CompareMode::Equivalente,
            1200,
            false,
        )
        .unwrap();

        let s_pao = res.items[0].offers_by_store["cwb-paodeacucar"].as_ref().unwrap();
        assert_eq!(s_pao.raw_name, "Lava Roupas em Pó OMO Lavagem Perfeita 1,6kg");
        assert_eq!(s_pao.match_kind, "similar");
        assert!(s_pao.is_equivalent_fallback);

        let cd_pao = res.items[1].offers_by_store["cwb-paodeacucar"].as_ref().unwrap();
        assert_eq!(cd_pao.raw_name, "Pasta de Dente Colgate Máxima Proteção 90g");
        assert_eq!(cd_pao.match_kind, "similar");
        assert!(cd_pao.is_equivalent_fallback);
    }
}
