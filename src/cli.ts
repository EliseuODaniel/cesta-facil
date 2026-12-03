import { crawlCuritiba } from "./collector.ts";
import { getB2BInsights, getCatalogStats, getDefaultDbPath, openDb } from "./db.ts";
import { compareBasket } from "./optimizer.ts";
import { startServer } from "./server.ts";

function formatBrl(cents: number | null | undefined): string {
  if (typeof cents !== "number") return "-";
  return `R$ ${(cents / 100).toFixed(2).replace(".", ",")}`;
}

async function main(): Promise<void> {
  const args = process.argv.slice(2);
  const cmd = args[0] ?? "help";
  const dbPath = getDefaultDbPath();
  const db = openDb(dbPath);

  if (cmd === "crawl") {
    let customQueries: string[] | undefined;
    const qIdx = args.indexOf("--queries");
    if (qIdx !== -1 && args[qIdx + 1]) {
      customQueries = args[qIdx + 1]
        .split(",")
        .map((s) => s.trim())
        .filter(Boolean);
    }

    console.log("Iniciando coleta em tempo real de Curitiba (CEP 80010-000)...");
    const report = await crawlCuritiba(db, customQueries ? { queries: customQueries } : {});
    console.log(`\nResumo da coleta (${report.durationMs} ms | RAM RSS ${report.peakRssMb} MB):`);
    console.log(`- Requisicoes HTTP: ${report.requestsCount}`);
    console.log(`- Trafego JSON: ${(report.bytesDownloaded / 1024).toFixed(1)} KB`);
    console.log(`- Produtos gravados/atualizados: ${report.productsUpserted}`);
    console.log(`- Redes com sucesso: ${report.storesOk}/${report.stores.length}\n`);

    for (const s of report.stores) {
      console.log(
        `  [${s.productsUpserted > 0 ? "OK" : "ERR"}] ${s.storeName.padEnd(15)} | ${String(s.productsUpserted).padStart(4)} SKUs | ${String(s.durationMs).padStart(5)} ms | region=${s.regionId ?? "none"}${s.error ? ` | erro=${s.error}` : ""}`,
      );
    }

    const stats = getCatalogStats(db, dbPath);
    console.log(
      `\nCatalogo total: ${stats.availableProducts} SKUs ativos | ${stats.distinctEans} EANs unicos | ${stats.sharedEans2Plus} EANs em 2+ redes | DB ${(stats.dbSizeBytes / 1024).toFixed(1)} KB`,
    );
    db.close();
    return;
  }

  if (cmd === "compare") {
    const modeIdx = args.indexOf("--mode");
    const mode =
      modeIdx !== -1 && args[modeIdx + 1] === "mesmo_ean" ? "mesmo_ean" : "equivalente";

    const items = args.slice(1).filter((a, i, arr) => {
      if (a === "--mode") return false;
      if (i > 0 && arr[i - 1] === "--mode") return false;
      return true;
    });

    if (items.length === 0) {
      console.error('Uso: node src/cli.ts compare "arroz 5kg" "leite integral 1l" ...');
      process.exitCode = 1;
      db.close();
      return;
    }

    const result = compareBasket(db, items, { mode });
    console.log(`\n=== RANKING CESTA CURITIBA (modo: ${result.mode}) ===`);
    result.ranking.forEach((r, idx) => {
      const couponNote = r.sponsoredCoupon
        ? ` | [Patrocinado: ${r.sponsoredCoupon.title} -> ${formatBrl(r.effectiveTotalCents)}]`
        : "";
      console.log(
        `#${idx + 1} ${r.storeName.padEnd(15)} | ${formatBrl(r.organicTotalCents).padStart(10)} | ${r.foundCount}/${r.totalItems} itens (${r.coveragePct}%)${couponNote}`,
      );
    });

    if (result.splitRecommendation) {
      const sp = result.splitRecommendation;
      console.log(
        `\nDivisao 2 mercados (${sp.storeAName} [${sp.itemsFromA}] + ${sp.storeBName} [${sp.itemsFromB}]): produtos ${formatBrl(sp.goodsTotalCents)} + deslocamento ${formatBrl(sp.transportCostCents)} = ${formatBrl(sp.totalWithTransportCents)} -> ${sp.recommended ? `RECOMENDADO (economia liquida ${formatBrl(sp.netSavingsVsBestSingleCents)})` : "NAO COMPENSA"}`,
      );
    }

    console.log("\n=== ITENS ENCONTRADOS ===");
    for (const item of result.items) {
      console.log(`\n* ${item.quantity}x "${item.query}"${item.pinnedEan ? ` [EAN ${item.pinnedEan}]` : ""}`);
      for (const r of result.ranking) {
        const offer = item.offersByStore[r.storeId];
        if (!offer) {
          console.log(`   - ${r.storeName.padEnd(14)}: indisponivel`);
        } else {
          const mark = item.cheapestStoreId === r.storeId ? " <-- MENOR" : "";
          console.log(
            `   - ${r.storeName.padEnd(14)}: ${formatBrl(offer.lineTotalCents).padStart(9)} | ${offer.rawName}${mark}`,
          );
        }
      }
    }
    db.close();
    return;
  }

  if (cmd === "stats") {
    const stats = getCatalogStats(db, dbPath);
    const insights = getB2BInsights(db);
    console.log(JSON.stringify({ stats, insights }, null, 2));
    db.close();
    return;
  }

  if (cmd === "serve") {
    const portIdx = args.indexOf("--port");
    const port = portIdx !== -1 && args[portIdx + 1] ? Number(args[portIdx + 1]) : 3456;
    await startServer(db, dbPath, port);
    console.log(`Cesta Curitiba PoC rodando em http://127.0.0.1:${port}`);
    return;
  }

  console.log(`Comandos disponiveis:
  node src/cli.ts crawl [--queries "arroz 5kg,leite 1l"]
  node src/cli.ts compare [--mode equivalente|mesmo_ean] "arroz 5kg" "feijao preto 1kg" ...
  node src/cli.ts stats
  node src/cli.ts serve [--port 3456]`);
  db.close();
}

main().catch((err) => {
  console.error("Erro fatal:", err);
  process.exitCode = 1;
});
