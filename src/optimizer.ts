import crypto from "node:crypto";
import type { DatabaseSync } from "node:sqlite";
import {
  extractPackInfo,
  hasExcludedTrap,
  normalizeText,
  tokenizeForSearch,
  type PackInfo,
} from "./normalizer.ts";
import {
  getActiveSponsoredCoupons,
  logSearchEvents,
  type SearchEventInput,
  type SponsoredCoupon,
} from "./db.ts";

export interface ParsedBasketLine {
  raw: string;
  quantity: number;
  query: string;
  normalizedQuery: string;
  desiredPack: PackInfo | null;
}

export interface ProductCandidateRow {
  id: number;
  store_id: string;
  external_id: string;
  ean: string | null;
  raw_name: string;
  normalized_name: string;
  brand: string | null;
  category: string | null;
  pack_qty: number | null;
  pack_unit: string | null;
  price_cents: number;
  list_price_cents: number | null;
  price_per_base_unit: number | null;
  base_unit_label: string | null;
  product_url: string | null;
  updated_at: string;
}

export interface MatchedOffer {
  storeId: string;
  storeName: string;
  rawName: string;
  brand: string | null;
  ean: string | null;
  unitPriceCents: number;
  lineTotalCents: number;
  pricePerBaseUnit: number | null;
  baseUnitLabel: string | null;
  productUrl: string | null;
  updatedAt: string;
  score: number;
}

export interface BasketItemComparison {
  rawLine: string;
  query: string;
  quantity: number;
  modeUsed: "equivalente" | "mesmo_ean";
  pinnedEan: string | null;
  offersByStore: Record<string, MatchedOffer | null>;
  cheapestStoreId: string | null;
  cheapestLineTotalCents: number | null;
}

export interface StoreBasketRanking {
  storeId: string;
  storeName: string;
  foundCount: number;
  totalItems: number;
  coveragePct: number;
  missingItems: string[];
  organicTotalCents: number;
  sponsoredCoupon: {
    title: string;
    discountCents: number;
    minBasketCents: number;
  } | null;
  effectiveTotalCents: number;
  savingsVsWorstOrganicCents: number;
}

export interface TwoStoreSplitRecommendation {
  recommended: boolean;
  storeAId: string;
  storeAName: string;
  storeBId: string;
  storeBName: string;
  itemsFromA: number;
  itemsFromB: number;
  foundCount: number;
  totalItems: number;
  goodsTotalCents: number;
  transportCostCents: number;
  totalWithTransportCents: number;
  netSavingsVsBestSingleCents: number;
  assignments: Array<{
    query: string;
    quantity: number;
    chosenStoreId: string;
    chosenStoreName: string;
    lineTotalCents: number;
    productName: string;
  }>;
}

export interface BasketComparisonResult {
  basketId: string;
  mode: "equivalente" | "mesmo_ean";
  transportCostCents: number;
  totalItems: number;
  items: BasketItemComparison[];
  ranking: StoreBasketRanking[];
  bestSingleStore: StoreBasketRanking | null;
  splitRecommendation: TwoStoreSplitRecommendation | null;
}

const STOPWORDS = new Set([
  "de",
  "da",
  "do",
  "das",
  "dos",
  "com",
  "sem",
  "para",
  "em",
  "na",
  "no",
  "e",
  "ou",
  "a",
  "o",
  "tipo",
]);

export function parseBasketLine(rawLine: string): ParsedBasketLine | null {
  const cleaned = rawLine.trim();
  if (!cleaned || cleaned.startsWith("#")) return null;

  let quantity = 1;
  let query = cleaned;

  const multPrefix = cleaned.match(/^(\d{1,2})\s*[xX*]\s+(.+)$/);
  if (multPrefix) {
    quantity = Math.max(1, Number.parseInt(multPrefix[1], 10));
    query = multPrefix[2].trim();
  } else {
    const numPrefix = cleaned.match(/^(\d{1,2})\s+([a-zA-ZÀ-ÿ].+)$/);
    if (numPrefix) {
      const maybeQty = Number.parseInt(numPrefix[1], 10);
      if (maybeQty >= 1 && maybeQty <= 30) {
        quantity = maybeQty;
        query = numPrefix[2].trim();
      }
    }
  }

  const normalizedQuery = normalizeText(query);
  if (!normalizedQuery) return null;

  return {
    raw: cleaned,
    quantity,
    query,
    normalizedQuery,
    desiredPack: extractPackInfo(query),
  };
}

function buildSearchTokens(query: string): { textTokens: string[]; allTokens: string[] } {
  const rawTokens = tokenizeForSearch(query);
  const allTokens = rawTokens.filter((t) => !STOPWORDS.has(t));
  const textTokens = allTokens.filter((t) => !/^\d+$/.test(t) && !/^(kg|g|ml|l|lt|un)$/.test(t));
  return { textTokens, allTokens };
}

function queryCandidates(db: DatabaseSync, parsed: ParsedBasketLine): ProductCandidateRow[] {
  const { textTokens, allTokens } = buildSearchTokens(parsed.query);
  const primary = textTokens.length > 0 ? textTokens : allTokens;
  if (primary.length === 0) return [];

  const selectCols = `
    p.id, p.store_id, p.external_id, p.ean, p.raw_name, p.normalized_name,
    p.brand, p.category, p.pack_qty, p.pack_unit, p.price_cents, p.list_price_cents,
    p.price_per_base_unit, p.base_unit_label, p.product_url, p.updated_at
  `;

  const ftsAnd = primary.map((t) => `"${t.replace(/"/g, "")}"*`).join(" AND ");
  let rows = db
    .prepare(`
      SELECT ${selectCols}
      FROM products_fts f
      JOIN products p ON p.id = f.rowid
      WHERE products_fts MATCH ? AND p.available = 1 AND p.price_cents > 0
      LIMIT 250
    `)
    .all(ftsAnd) as unknown as ProductCandidateRow[];

  if (rows.length < 4 && primary.length > 1) {
    const ftsOr = primary.map((t) => `"${t.replace(/"/g, "")}"*`).join(" OR ");
    rows = db
      .prepare(`
        SELECT ${selectCols}
        FROM products_fts f
        JOIN products p ON p.id = f.rowid
        WHERE products_fts MATCH ? AND p.available = 1 AND p.price_cents > 0
        LIMIT 250
      `)
      .all(ftsOr) as unknown as ProductCandidateRow[];
  }

  return rows;
}

function scoreCandidate(
  parsed: ParsedBasketLine,
  textTokens: string[],
  row: ProductCandidateRow,
): number {
  const prodNorm = row.normalized_name;
  const catNorm = row.category ? normalizeText(row.category) : "";

  if (hasExcludedTrap(parsed.normalizedQuery, prodNorm, catNorm)) {
    return -1000;
  }

  const prodWords = new Set(tokenizeForSearch(prodNorm));
  let matchedTokens = 0;
  for (const tok of textTokens) {
    if (prodWords.has(tok) || prodNorm.includes(tok)) {
      matchedTokens += 1;
    }
  }

  if (matchedTokens === 0) return -1000;
  const coverageRatio = matchedTokens / Math.max(1, textTokens.length);
  if (textTokens.length >= 2 && coverageRatio < 0.5) {
    return -1000;
  }

  let score = coverageRatio * 100;

  // Bonus forte para aderencia exata de tamanho/peso/volume (ex: arroz 5kg vs 1kg)
  if (parsed.desiredPack) {
    if (row.pack_qty && row.pack_unit === parsed.desiredPack.unit) {
      const ratio =
        Math.min(row.pack_qty, parsed.desiredPack.qty) /
        Math.max(row.pack_qty, parsed.desiredPack.qty);
      if (ratio >= 0.95) {
        score += 65;
      } else if (ratio >= 0.7) {
        score += 25;
      } else {
        score -= 45 * (1 - ratio);
      }
    } else {
      score -= 20;
    }
  }

  // Bonus leve se o primeiro termo principal aparece no inicio do titulo (ex: "Arroz..." vs "Tempero para Arroz")
  if (textTokens[0] && prodNorm.startsWith(textTokens[0])) {
    score += 12;
  }

  return score;
}

function pickBestPerStore(
  scored: Array<{ row: ProductCandidateRow; score: number }>,
  storeIds: string[],
  storeNameMap: Map<string, string>,
  quantity: number,
  pinnedEan: string | null,
): Record<string, MatchedOffer | null> {
  const result: Record<string, MatchedOffer | null> = {};
  for (const storeId of storeIds) {
    const candidates = scored
      .filter((c) => c.row.store_id === storeId && (!pinnedEan || c.row.ean === pinnedEan))
      .sort((a, b) => {
        // Prioriza faixa de score relevante (>= 15 pts de diferenca) antes do menor preco
        const scoreBucketDiff = Math.floor(b.score / 25) - Math.floor(a.score / 25);
        if (scoreBucketDiff !== 0) return scoreBucketDiff;
        if (a.row.price_cents !== b.row.price_cents) {
          return a.row.price_cents - b.row.price_cents;
        }
        return b.score - a.score;
      });

    const top = candidates[0];
    if (!top) {
      result[storeId] = null;
      continue;
    }

    result[storeId] = {
      storeId,
      storeName: storeNameMap.get(storeId) ?? storeId,
      rawName: top.row.raw_name,
      brand: top.row.brand,
      ean: top.row.ean,
      unitPriceCents: top.row.price_cents,
      lineTotalCents: top.row.price_cents * quantity,
      pricePerBaseUnit: top.row.price_per_base_unit,
      baseUnitLabel: top.row.base_unit_label,
      productUrl: top.row.product_url,
      updatedAt: top.row.updated_at,
      score: Number(top.score.toFixed(1)),
    };
  }
  return result;
}

function chooseSharedEan(
  scored: Array<{ row: ProductCandidateRow; score: number }>,
): string | null {
  const eanStats = new Map<
    string,
    { stores: Set<string>; bestScore: number; minPrice: number }
  >();

  for (const item of scored) {
    if (!item.row.ean) continue;
    let st = eanStats.get(item.row.ean);
    if (!st) {
      st = { stores: new Set(), bestScore: item.score, minPrice: item.row.price_cents };
      eanStats.set(item.row.ean, st);
    }
    st.stores.add(item.row.store_id);
    st.bestScore = Math.max(st.bestScore, item.score);
    st.minPrice = Math.min(st.minPrice, item.row.price_cents);
  }

  const shared = Array.from(eanStats.entries())
    .filter(([, s]) => s.stores.size >= 2)
    .sort((a, b) => {
      if (b[1].stores.size !== a[1].stores.size) return b[1].stores.size - a[1].stores.size;
      const scoreDiff = Math.floor(b[1].bestScore / 20) - Math.floor(a[1].bestScore / 20);
      if (scoreDiff !== 0) return scoreDiff;
      return a[1].minPrice - b[1].minPrice;
    });

  return shared[0]?.[0] ?? null;
}

export function compareBasket(
  db: DatabaseSync,
  rawLines: readonly string[],
  options: {
    mode?: "equivalente" | "mesmo_ean";
    transportCostCents?: number;
    logTelemetry?: boolean;
  } = {},
): BasketComparisonResult {
  const mode = options.mode ?? "equivalente";
  const transportCostCents = options.transportCostCents ?? 1200;
  const basketId = crypto.randomUUID();
  const nowIso = new Date().toISOString();

  const stores = db
    .prepare("SELECT id, name FROM stores ORDER BY name ASC")
    .all() as Array<{ id: string; name: string }>;
  const storeIds = stores.map((s) => s.id);
  const storeNameMap = new Map(stores.map((s) => [s.id, s.name]));
  const coupons = getActiveSponsoredCoupons(db);

  const parsedLines = rawLines
    .map(parseBasketLine)
    .filter((p): p is ParsedBasketLine => p !== null);

  const items: BasketItemComparison[] = [];
  const telemetryEvents: SearchEventInput[] = [];

  for (const parsed of parsedLines) {
    const { textTokens } = buildSearchTokens(parsed.query);
    const rawCandidates = queryCandidates(db, parsed);

    const scored = rawCandidates
      .map((row) => ({ row, score: scoreCandidate(parsed, textTokens, row) }))
      .filter((x) => x.score > 0);

    const maxScore = scored.reduce((m, c) => Math.max(m, c.score), 0);
    // Descarta candidatos muito abaixo do melhor score (ex: 1kg quando existe 5kg no catalogo)
    const filteredScored = scored.filter((c) => c.score >= maxScore - 50);

    const pinnedEan = mode === "mesmo_ean" ? chooseSharedEan(filteredScored) : null;
    const offersByStore = pickBestPerStore(
      filteredScored,
      storeIds,
      storeNameMap,
      parsed.quantity,
      pinnedEan,
    );

    let cheapestStoreId: string | null = null;
    let cheapestLineTotalCents: number | null = null;
    let cheapestEan: string | null = pinnedEan;

    for (const storeId of storeIds) {
      const offer = offersByStore[storeId];
      if (!offer) continue;
      if (cheapestLineTotalCents === null || offer.lineTotalCents < cheapestLineTotalCents) {
        cheapestLineTotalCents = offer.lineTotalCents;
        cheapestStoreId = storeId;
        cheapestEan = offer.ean ?? cheapestEan;
      }
    }

    items.push({
      rawLine: parsed.raw,
      query: parsed.query,
      quantity: parsed.quantity,
      modeUsed: mode,
      pinnedEan,
      offersByStore,
      cheapestStoreId,
      cheapestLineTotalCents,
    });

    telemetryEvents.push({
      basketId,
      queryText: parsed.query,
      normalizedQuery: parsed.normalizedQuery,
      matchedEan: cheapestEan,
      bestPriceCents: cheapestLineTotalCents,
      createdAt: nowIso,
    });
  }

  if (options.logTelemetry !== false && telemetryEvents.length > 0) {
    logSearchEvents(db, telemetryEvents);
  }

  const totalItems = items.length;
  const couponsByStore = new Map<string, SponsoredCoupon[]>();
  for (const c of coupons) {
    const list = couponsByStore.get(c.storeId) ?? [];
    list.push(c);
    couponsByStore.set(c.storeId, list);
  }

  const rawRankings: StoreBasketRanking[] = storeIds.map((storeId) => {
    let foundCount = 0;
    let organicTotalCents = 0;
    const missingItems: string[] = [];

    for (const item of items) {
      const offer = item.offersByStore[storeId];
      if (offer) {
        foundCount += 1;
        organicTotalCents += offer.lineTotalCents;
      } else {
        missingItems.push(item.query);
      }
    }

    const storeCoupons = couponsByStore.get(storeId) ?? [];
    const eligibleCoupon =
      storeCoupons
        .filter((c) => organicTotalCents >= c.minBasketCents)
        .sort((a, b) => b.discountCents - a.discountCents)[0] ?? null;

    const effectiveTotalCents = eligibleCoupon
      ? Math.max(0, organicTotalCents - eligibleCoupon.discountCents)
      : organicTotalCents;

    return {
      storeId,
      storeName: storeNameMap.get(storeId) ?? storeId,
      foundCount,
      totalItems,
      coveragePct: totalItems > 0 ? Math.round((foundCount * 100) / totalItems) : 0,
      missingItems,
      organicTotalCents,
      sponsoredCoupon: eligibleCoupon
        ? {
            title: eligibleCoupon.title,
            discountCents: eligibleCoupon.discountCents,
            minBasketCents: eligibleCoupon.minBasketCents,
          }
        : null,
      effectiveTotalCents,
      savingsVsWorstOrganicCents: 0,
    };
  });

  // Ordena priorizando maior cobertura; entre empatados em cobertura (ou >= 70%), menor preco efetivo
  const ranking = rawRankings.sort((a, b) => {
    if (b.foundCount !== a.foundCount) return b.foundCount - a.foundCount;
    return a.effectiveTotalCents - b.effectiveTotalCents;
  });

  const maxOrganicAmongFound = ranking
    .filter((r) => r.foundCount > 0)
    .reduce((m, r) => Math.max(m, r.organicTotalCents), 0);

  for (const r of ranking) {
    if (r.foundCount > 0 && maxOrganicAmongFound > r.organicTotalCents) {
      r.savingsVsWorstOrganicCents = maxOrganicAmongFound - r.organicTotalCents;
    }
  }

  const bestSingleStore = ranking.find((r) => r.foundCount > 0) ?? null;

  // Otimizacao de divisao em 2 mercados (considerando custo de deslocamento/frete)
  let splitRecommendation: TwoStoreSplitRecommendation | null = null;
  if (bestSingleStore && storeIds.length >= 2 && totalItems >= 2) {
    let bestPair: TwoStoreSplitRecommendation | null = null;

    for (let i = 0; i < storeIds.length; i++) {
      for (let j = i + 1; j < storeIds.length; j++) {
        const sA = storeIds[i];
        const sB = storeIds[j];
        let foundCount = 0;
        let goodsTotalCents = 0;
        let itemsFromA = 0;
        let itemsFromB = 0;
        const assignments: TwoStoreSplitRecommendation["assignments"] = [];

        for (const item of items) {
          const oA = item.offersByStore[sA];
          const oB = item.offersByStore[sB];
          if (!oA && !oB) continue;
          foundCount += 1;
          const pickA = !oB || (oA !== null && oA.lineTotalCents <= oB.lineTotalCents);
          const chosen = pickA ? oA! : oB!;
          if (pickA) itemsFromA += 1;
          else itemsFromB += 1;
          goodsTotalCents += chosen.lineTotalCents;
          assignments.push({
            query: item.query,
            quantity: item.quantity,
            chosenStoreId: chosen.storeId,
            chosenStoreName: chosen.storeName,
            lineTotalCents: chosen.lineTotalCents,
            productName: chosen.rawName,
          });
        }

        if (itemsFromA === 0 || itemsFromB === 0) continue;
        if (foundCount < bestSingleStore.foundCount) continue;

        const totalWithTransportCents = goodsTotalCents + transportCostCents;
        const netSavingsVsBestSingleCents =
          bestSingleStore.organicTotalCents - totalWithTransportCents;

        if (
          !bestPair ||
          foundCount > bestPair.foundCount ||
          (foundCount === bestPair.foundCount &&
            totalWithTransportCents < bestPair.totalWithTransportCents)
        ) {
          bestPair = {
            recommended: netSavingsVsBestSingleCents > 0,
            storeAId: sA,
            storeAName: storeNameMap.get(sA) ?? sA,
            storeBId: sB,
            storeBName: storeNameMap.get(sB) ?? sB,
            itemsFromA,
            itemsFromB,
            foundCount,
            totalItems,
            goodsTotalCents,
            transportCostCents,
            totalWithTransportCents,
            netSavingsVsBestSingleCents,
            assignments,
          };
        }
      }
    }

    splitRecommendation = bestPair;
  }

  return {
    basketId,
    mode,
    transportCostCents,
    totalItems,
    items,
    ranking,
    bestSingleStore,
    splitRecommendation,
  };
}
