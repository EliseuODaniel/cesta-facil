import type { DatabaseSync } from "node:sqlite";
import {
  CURITIBA_STORES,
  CESTA_BASICA_QUERIES,
  type StoreConfig,
} from "./stores.ts";
import {
  computePricePerBaseUnit,
  extractPackInfo,
  normalizeText,
  validateEan,
} from "./normalizer.ts";
import {
  recordCrawlRun,
  seedStoresAndCoupons,
  updateStoreCrawlMeta,
  upsertProductsBatch,
  type ProductUpsertInput,
} from "./db.ts";

interface VtexSeller {
  sellerId?: string;
  commertialOffer?: {
    Price?: number;
    ListPrice?: number;
    AvailableQuantity?: number;
    IsAvailable?: boolean;
  };
}

interface VtexItem {
  itemId?: string;
  ean?: string;
  name?: string;
  nameComplete?: string;
  images?: Array<{ imageUrl?: string }>;
  sellers?: VtexSeller[];
}

interface VtexProduct {
  productId?: string;
  productName?: string;
  brand?: string;
  categories?: string[];
  link?: string;
  linkText?: string;
  items?: VtexItem[];
}

interface VtexSearchResponse {
  products?: VtexProduct[];
  recordsFiltered?: number;
}

export interface StoreCrawlReport {
  storeId: string;
  storeName: string;
  regionId: string | null;
  requests: number;
  bytes: number;
  productsUpserted: number;
  historyLogged: number;
  durationMs: number;
  error: string | null;
}

export interface CrawlReport {
  startedAt: string;
  finishedAt: string;
  durationMs: number;
  requestsCount: number;
  bytesDownloaded: number;
  productsUpserted: number;
  historyLogged: number;
  peakRssMb: number;
  storesOk: number;
  stores: StoreCrawlReport[];
}

const DEFAULT_HEADERS: Record<string, string> = {
  Accept: "application/json",
  "Accept-Encoding": "gzip, deflate, br",
  "User-Agent":
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
};

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function buildVtexSegmentCookie(regionId: string): string {
  const payload = {
    campaigns: null,
    channel: "1",
    priceTables: null,
    regionId,
    utm_campaign: null,
    utm_source: null,
    utmi_campaign: null,
    currencyCode: "BRL",
    currencySymbol: "R$",
    countryCode: "BRA",
    cultureInfo: "pt-BR",
    admin_cultureInfo: "pt-BR",
    channelPrivacy: "public",
  };
  return Buffer.from(JSON.stringify(payload), "utf8").toString("base64");
}

async function fetchJsonWithRetry<T>(
  url: string,
  extraHeaders: Record<string, string> = {},
  timeoutMs = 10000,
  maxRetries = 2,
): Promise<{ data: T; bytes: number; requests: number }> {
  let requests = 0;
  let lastError: unknown;

  for (let attempt = 0; attempt <= maxRetries; attempt++) {
    requests += 1;
    try {
      const res = await fetch(url, {
        method: "GET",
        headers: { ...DEFAULT_HEADERS, ...extraHeaders },
        signal: AbortSignal.timeout(timeoutMs),
      });

      if (res.status === 429 || res.status >= 500) {
        const text = await res.text().catch(() => "");
        throw new Error(`HTTP ${res.status} (${text.slice(0, 80)})`);
      }
      if (!res.ok) {
        throw new Error(`HTTP ${res.status} em ${url}`);
      }

      const rawText = await res.text();
      const bytes = Buffer.byteLength(rawText, "utf8");
      const data = JSON.parse(rawText) as T;
      return { data, bytes, requests };
    } catch (err) {
      lastError = err;
      if (attempt < maxRetries) {
        await sleep(300 * (attempt + 1));
      }
    }
  }

  throw lastError instanceof Error ? lastError : new Error(String(lastError));
}

export async function resolveVtexRegionId(
  store: StoreConfig,
): Promise<{ regionId: string | null; bytes: number; requests: number }> {
  const url = `${store.baseUrl}/api/checkout/pub/regions?country=BRA&postalCode=${encodeURIComponent(store.postalCode)}`;
  try {
    const { data, bytes, requests } = await fetchJsonWithRetry<Array<{ id?: string }>>(url);
    const regionId = Array.isArray(data) && data[0]?.id ? data[0].id : null;
    return { regionId, bytes, requests };
  } catch {
    return { regionId: null, bytes: 0, requests: 1 };
  }
}

function buildSearchUrl(
  store: StoreConfig,
  regionId: string | null,
  query: string,
  count: number,
  page: number,
): { url: string; headers: Record<string, string> } {
  const params = new URLSearchParams({
    query,
    count: String(count),
    page: String(page),
  });

  if (store.hideUnavailableItems) {
    params.set("hideUnavailableItems", "true");
  }

  const headers: Record<string, string> = {};
  if (regionId) {
    if (store.regionStrategy === "query") {
      params.set("region-id", regionId);
    } else {
      headers.Cookie = `vtex_segment=${buildVtexSegmentCookie(regionId)}`;
    }
  }

  return {
    url: `${store.baseUrl}/api/io/_v/api/intelligent-search/product_search/?${params.toString()}`,
    headers,
  };
}

function pickBestOffer(item: VtexItem): {
  priceReais: number;
  listPriceReais: number | null;
  available: boolean;
} | null {
  const sellers = item.sellers ?? [];
  const inStock = sellers
    .filter((s) => {
      const o = s.commertialOffer;
      return o && typeof o.Price === "number" && o.Price > 0 && (o.AvailableQuantity ?? 0) > 0;
    })
    .sort((a, b) => (a.commertialOffer?.Price ?? 0) - (b.commertialOffer?.Price ?? 0));

  if (inStock.length === 0) return null;

  const best = inStock[0].commertialOffer!;
  return {
    priceReais: best.Price!,
    listPriceReais:
      typeof best.ListPrice === "number" && best.ListPrice > 0 ? best.ListPrice : null,
    available: true,
  };
}

function normalizeVtexProduct(
  store: StoreConfig,
  prod: VtexProduct,
  nowIso: string,
): ProductUpsertInput | null {
  const items = prod.items ?? [];
  if (items.length === 0) return null;

  let chosenItem: VtexItem | null = null;
  let chosenOffer: ReturnType<typeof pickBestOffer> = null;

  for (const item of items) {
    const offer = pickBestOffer(item);
    if (offer) {
      chosenItem = item;
      chosenOffer = offer;
      break;
    }
  }

  if (!chosenItem || !chosenOffer) return null;

  const rawName = (prod.productName || chosenItem.nameComplete || chosenItem.name || "").trim();
  if (!rawName) return null;

  const priceCents = Math.round(chosenOffer.priceReais * 100);
  if (priceCents <= 0) return null;

  const listPriceCents = chosenOffer.listPriceReais
    ? Math.round(chosenOffer.listPriceReais * 100)
    : null;

  const externalId = String(chosenItem.itemId || prod.productId || "");
  if (!externalId) return null;

  const ean = validateEan(chosenItem.ean);
  const pack = extractPackInfo(rawName);
  const perBase = computePricePerBaseUnit(priceCents, pack);
  const category = Array.isArray(prod.categories) && prod.categories[0]
    ? prod.categories[0].replace(/^\/|\/$/g, "").replace(/\//g, " > ")
    : null;

  const relLink = prod.link || (prod.linkText ? `/${prod.linkText}/p` : null);
  const productUrl = relLink
    ? relLink.startsWith("http")
      ? relLink
      : `${store.baseUrl}${relLink.startsWith("/") ? "" : "/"}${relLink}`
    : null;

  const imageUrl = chosenItem.images?.[0]?.imageUrl ?? null;

  return {
    storeId: store.id,
    externalId,
    ean,
    rawName,
    normalizedName: normalizeText(rawName),
    brand: prod.brand ? prod.brand.trim() : null,
    category,
    packQty: pack ? pack.qty : null,
    packUnit: pack ? pack.unit : null,
    priceCents,
    listPriceCents,
    pricePerBaseUnit: perBase ? perBase.value : null,
    baseUnitLabel: perBase ? perBase.label : null,
    available: chosenOffer.available,
    imageUrl,
    productUrl,
    updatedAt: nowIso,
  };
}

async function runPool<T>(
  tasks: readonly T[],
  concurrency: number,
  minDelayMs: number,
  worker: (item: T) => Promise<void>,
): Promise<void> {
  let cursor = 0;
  const workers = Array.from({ length: Math.min(concurrency, tasks.length) }, async () => {
    while (cursor < tasks.length) {
      const idx = cursor++;
      await worker(tasks[idx]);
      if (minDelayMs > 0) {
        await sleep(minDelayMs);
      }
    }
  });
  await Promise.all(workers);
}

async function crawlSingleStore(
  db: DatabaseSync,
  store: StoreConfig,
  queries: readonly string[],
  countPerQuery: number,
): Promise<StoreCrawlReport> {
  const t0 = performance.now();
  let requests = 0;
  let bytes = 0;

  try {
    const reg = await resolveVtexRegionId(store);
    requests += reg.requests;
    bytes += reg.bytes;

    const collected = new Map<string, ProductUpsertInput>();
    const nowIso = new Date().toISOString();

    await runPool(queries, store.maxConcurrency, store.minDelayMs, async (q) => {
      const { url, headers } = buildSearchUrl(store, reg.regionId, q, countPerQuery, 1);
      try {
        const res = await fetchJsonWithRetry<VtexSearchResponse>(url, headers);
        requests += res.requests;
        bytes += res.bytes;

        for (const prod of res.data.products ?? []) {
          const normalized = normalizeVtexProduct(store, prod, nowIso);
          if (normalized) {
            collected.set(normalized.externalId, normalized);
          }
        }
      } catch {
        // Falha pontual em 1 query nao interrompe o restante do catalogo da loja
      }
    });

    const items = Array.from(collected.values());
    const { upserted, historyLogged } = upsertProductsBatch(db, items);
    updateStoreCrawlMeta(db, store.id, reg.regionId, nowIso);

    return {
      storeId: store.id,
      storeName: store.name,
      regionId: reg.regionId,
      requests,
      bytes,
      productsUpserted: upserted,
      historyLogged,
      durationMs: Math.round(performance.now() - t0),
      error: items.length === 0 ? "Nenhum produto disponivel retornado" : null,
    };
  } catch (err) {
    return {
      storeId: store.id,
      storeName: store.name,
      regionId: null,
      requests,
      bytes,
      productsUpserted: 0,
      historyLogged: 0,
      durationMs: Math.round(performance.now() - t0),
      error: err instanceof Error ? err.message : String(err),
    };
  }
}

export async function crawlCuritiba(
  db: DatabaseSync,
  options: {
    queries?: readonly string[];
    countPerQuery?: number;
    stores?: readonly StoreConfig[];
  } = {},
): Promise<CrawlReport> {
  const stores = options.stores ?? CURITIBA_STORES;
  const queries = options.queries ?? CESTA_BASICA_QUERIES;
  const countPerQuery = options.countPerQuery ?? 16;

  seedStoresAndCoupons(db, stores);

  const startedAt = new Date().toISOString();
  const t0 = performance.now();

  const storeReports = await Promise.all(
    stores.map((s) => crawlSingleStore(db, s, queries, countPerQuery)),
  );

  const finishedAt = new Date().toISOString();
  const durationMs = Math.round(performance.now() - t0);
  const requestsCount = storeReports.reduce((acc, r) => acc + r.requests, 0);
  const bytesDownloaded = storeReports.reduce((acc, r) => acc + r.bytes, 0);
  const productsUpserted = storeReports.reduce((acc, r) => acc + r.productsUpserted, 0);
  const historyLogged = storeReports.reduce((acc, r) => acc + r.historyLogged, 0);
  const storesOk = storeReports.filter((r) => r.productsUpserted > 0).length;
  const peakRssMb = Number((process.memoryUsage().rss / (1024 * 1024)).toFixed(2));

  recordCrawlRun(db, {
    startedAt,
    finishedAt,
    durationMs,
    requestsCount,
    bytesDownloaded,
    productsUpserted,
    peakRssMb,
    storesOk,
    status: storesOk === stores.length ? "ok" : storesOk > 0 ? "partial" : "failed",
  });

  return {
    startedAt,
    finishedAt,
    durationMs,
    requestsCount,
    bytesDownloaded,
    productsUpserted,
    historyLogged,
    peakRssMb,
    storesOk,
    stores: storeReports,
  };
}
