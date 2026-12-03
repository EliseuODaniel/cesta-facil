import assert from "node:assert/strict";
import test from "node:test";
import {
  computePricePerBaseUnit,
  extractPackInfo,
  hasExcludedTrap,
  normalizeText,
  validateEan,
} from "../src/normalizer.ts";
import {
  getB2BInsights,
  openDb,
  seedStoresAndCoupons,
  upsertProductsBatch,
  type ProductUpsertInput,
} from "../src/db.ts";
import { compareBasket, parseBasketLine } from "../src/optimizer.ts";
import { CURITIBA_STORES } from "../src/stores.ts";

function makeProd(overrides: Partial<ProductUpsertInput> & { storeId: string; externalId: string; rawName: string; priceCents: number }): ProductUpsertInput {
  const pack = extractPackInfo(overrides.rawName);
  const perBase = computePricePerBaseUnit(overrides.priceCents, pack);
  return {
    storeId: overrides.storeId,
    externalId: overrides.externalId,
    ean: overrides.ean ?? null,
    rawName: overrides.rawName,
    normalizedName: normalizeText(overrides.rawName),
    brand: overrides.brand ?? null,
    category: overrides.category ?? null,
    packQty: pack ? pack.qty : null,
    packUnit: pack ? pack.unit : null,
    priceCents: overrides.priceCents,
    listPriceCents: overrides.listPriceCents ?? overrides.priceCents,
    pricePerBaseUnit: perBase ? perBase.value : null,
    baseUnitLabel: perBase ? perBase.label : null,
    available: overrides.available ?? true,
    imageUrl: null,
    productUrl: null,
    updatedAt: overrides.updatedAt ?? "2026-12-03T12:00:00.000Z",
  };
}

test("extractPackInfo e computePricePerBaseUnit extraem pesos, volumes e multipacks", () => {
  const p1 = extractPackInfo("Arroz Branco Tio Joao Tipo 1 5kg");
  assert.deepEqual(p1, { qty: 5000, unit: "g" });
  assert.deepEqual(computePricePerBaseUnit(2990, p1), { value: 5.98, label: "R$/kg" });

  const p2 = extractPackInfo("Refrigerante Cola 12x350ml");
  assert.deepEqual(p2, { qty: 4200, unit: "ml" });

  const p3 = extractPackInfo("Agua Mineral 1,5L");
  assert.deepEqual(p3, { qty: 1500, unit: "ml" });

  const p4 = extractPackInfo("Papel Higienico Neve Folha Dupla 12 Rolos");
  assert.deepEqual(p4, { qty: 12, unit: "un" });
});

test("validateEan aceita EANs validos e rejeita nulos/zeros", () => {
  assert.equal(validateEan("7893500020158"), "7893500020158");
  assert.equal(validateEan("0000000000000"), null);
  assert.equal(validateEan("123"), null);
  assert.equal(validateEan(null), null);
});

test("hasExcludedTrap bloqueia racao pet e derivados enganosos", () => {
  assert.equal(
    hasExcludedTrap("arroz 5kg", "racao seca purina dog chow carne frango e arroz 2,5kg"),
    true,
  );
  assert.equal(
    hasExcludedTrap("leite integral 1l", "doce de leite mimosa 400g"),
    true,
  );
  assert.equal(
    hasExcludedTrap("leite integral 1l", "leite uht integral lider 1l"),
    false,
  );
  assert.equal(
    hasExcludedTrap("arroz 5kg", "arroz branco tio joao tipo 1 5kg"),
    false,
  );
});

test("SQLite FTS5 + price_history + B2B insights funcionam sem acentos", () => {
  const db = openDb(":memory:");
  seedStoresAndCoupons(db, CURITIBA_STORES);

  const r1 = upsertProductsBatch(db, [
    makeProd({
      storeId: "muffato",
      externalId: "m1",
      ean: "7893500020158",
      rawName: "Arroz Branco Tio João 5kg",
      priceCents: 3190,
    }),
    makeProd({
      storeId: "festval",
      externalId: "f1",
      ean: "7893500020158",
      rawName: "Arroz Branco Tipo 1 Tio João 5kg",
      priceCents: 3990,
    }),
  ]);
  assert.equal(r1.upserted, 2);
  assert.equal(r1.historyLogged, 2);

  // Atualiza mesmo preco -> nao duplica history; muda preco -> registra history
  const r2 = upsertProductsBatch(db, [
    makeProd({
      storeId: "muffato",
      externalId: "m1",
      ean: "7893500020158",
      rawName: "Arroz Branco Tio João 5kg",
      priceCents: 3190,
    }),
    makeProd({
      storeId: "festval",
      externalId: "f1",
      ean: "7893500020158",
      rawName: "Arroz Branco Tipo 1 Tio João 5kg",
      priceCents: 3790,
    }),
  ]);
  assert.equal(r2.historyLogged, 1);

  const ftsHits = db
    .prepare("SELECT rowid FROM products_fts WHERE products_fts MATCH 'joao'")
    .all();
  assert.equal(ftsHits.length, 2);

  const insights = getB2BInsights(db);
  assert.equal(insights.topPriceSpreads.length, 1);
  assert.equal((insights.topPriceSpreads[0] as { minPriceCents: number }).minPriceCents, 3190);
  db.close();
});

test("compareBasket calcula ranking, divisao 2 mercados e cupom patrocinado transparente", () => {
  assert.deepEqual(parseBasketLine("2x leite integral 1l")?.quantity, 2);

  const db = openDb(":memory:");
  seedStoresAndCoupons(db, CURITIBA_STORES);

  upsertProductsBatch(db, [
    // Muffato barato no arroz (R$ 30) e leite (R$ 5), caro no cafe (R$ 40)
    makeProd({ storeId: "muffato", externalId: "m-arroz", ean: "7890000000011", rawName: "Arroz Branco 5kg", priceCents: 3000 }),
    makeProd({ storeId: "muffato", externalId: "m-leite", ean: "7890000000022", rawName: "Leite Integral 1L", priceCents: 500 }),
    makeProd({ storeId: "muffato", externalId: "m-cafe", ean: "7890000000033", rawName: "Cafe Torrado 500g", priceCents: 4000 }),
    // Atacadao caro no arroz (R$ 45) e leite (R$ 7), barato no cafe (R$ 15)
    makeProd({ storeId: "atacadao", externalId: "a-arroz", ean: "7890000000011", rawName: "Arroz Branco 5kg", priceCents: 4500 }),
    makeProd({ storeId: "atacadao", externalId: "a-leite", ean: "7890000000022", rawName: "Leite Integral 1L", priceCents: 700 }),
    makeProd({ storeId: "atacadao", externalId: "a-cafe", ean: "7890000000033", rawName: "Cafe Torrado 500g", priceCents: 1500 }),
    // Festval testa cupom acima de R$ 150 (desconto R$ 15)
    makeProd({ storeId: "festval", externalId: "f-arroz", ean: "7890000000011", rawName: "Arroz Branco 5kg", priceCents: 6000 }),
    makeProd({ storeId: "festval", externalId: "f-leite", ean: "7890000000022", rawName: "Leite Integral 1L", priceCents: 1000 }),
    makeProd({ storeId: "festval", externalId: "f-cafe", ean: "7890000000033", rawName: "Cafe Torrado 500g", priceCents: 9000 }),
    // Armadilha que deve ser ignorada
    makeProd({ storeId: "atacadao", externalId: "a-racao", rawName: "Racao Cachorro Arroz 5kg", priceCents: 1000 }),
  ]);

  const res = compareBasket(
    db,
    ["arroz 5kg", "2x leite integral 1l", "cafe 500g"],
    { mode: "mesmo_ean", transportCostCents: 1000 },
  );

  // Atacadao: 45 + 14 + 15 = 74,00 (R$ 7400)
  // Muffato: 30 + 10 + 40 = 80,00 (R$ 8000)
  // Festval: 60 + 20 + 90 = 170,00 -> com cupom R$ 15 => 155,00 (organico preservado em 17000)
  assert.equal(res.bestSingleStore?.storeId, "atacadao");
  assert.equal(res.bestSingleStore?.organicTotalCents, 7400);

  const festvalRank = res.ranking.find((r) => r.storeId === "festval");
  assert.equal(festvalRank?.organicTotalCents, 17000);
  assert.equal(festvalRank?.effectiveTotalCents, 15500);

  // Divisao Muffato (arroz 30 + 2x leite 10) + Atacadao (cafe 15) = 55 + 10 transporte = 65 < 74!
  assert.equal(res.splitRecommendation?.recommended, true);
  assert.equal(res.splitRecommendation?.goodsTotalCents, 5500);
  assert.equal(res.splitRecommendation?.totalWithTransportCents, 6500);
  assert.equal(res.splitRecommendation?.netSavingsVsBestSingleCents, 900);

  db.close();
});
