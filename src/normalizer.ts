export type PackUnit = "g" | "ml" | "un";

export interface PackInfo {
  qty: number;
  unit: PackUnit;
}

export interface BaseUnitPrice {
  value: number;
  label: "R$/kg" | "R$/L" | "R$/un";
}

export function stripAccents(input: string): string {
  return input
    .normalize("NFD")
    .replace(/[\u0300-\u036f]/g, "");
}

export function normalizeText(input: string): string {
  return stripAccents(input)
    .toLowerCase()
    .replace(/[^a-z0-9.,/\s-]/g, " ")
    .replace(/\s+/g, " ")
    .trim();
}

export function tokenizeForSearch(input: string): string[] {
  const norm = normalizeText(input)
    .replace(/(\d)([a-z])/g, "$1 $2")
    .replace(/([a-z])(\d)/g, "$1 $2");
  return norm
    .split(/[\s,./-]+/)
    .map((t) => t.trim())
    .filter((t) => t.length >= 2 || /^\d+$/.test(t));
}

export function validateEan(raw: string | null | undefined): string | null {
  if (!raw) return null;
  const digits = raw.replace(/\D/g, "");
  if (digits.length < 8 || digits.length > 14) return null;
  if (/^0+$/.test(digits)) return null;
  return digits;
}

function parsePtNumber(raw: string): number {
  return Number.parseFloat(raw.replace(",", "."));
}

export function extractPackInfo(name: string): PackInfo | null {
  const norm = normalizeText(name);

  // Multipacks ex: "12x350ml", "6 x 1l", "4x500g"
  const multiMatch = norm.match(/\b(\d{1,3})\s*x\s*(\d+(?:[.,]\d+)?)\s*(kg|g|ml|l|lt|litro|litros)\b/);
  if (multiMatch) {
    const count = Number.parseInt(multiMatch[1], 10);
    const unitVal = parsePtNumber(multiMatch[2]);
    const unitRaw = multiMatch[3];
    if (count > 0 && unitVal > 0) {
      if (unitRaw === "kg") return { qty: count * unitVal * 1000, unit: "g" };
      if (unitRaw === "g") return { qty: count * unitVal, unit: "g" };
      if (unitRaw === "ml") return { qty: count * unitVal, unit: "ml" };
      return { qty: count * unitVal * 1000, unit: "ml" };
    }
  }

  // Peso / Volume explícito: ex "5kg", "1,5 kg", "500g", "1l", "1 litro", "900ml"
  const measureMatch = norm.match(/\b(\d+(?:[.,]\d+)?)\s*(kg|kilo|kilos|g|gr|ml|l|lt|litro|litros)\b/);
  if (measureMatch) {
    const val = parsePtNumber(measureMatch[1]);
    const u = measureMatch[2];
    if (val > 0) {
      if (u === "kg" || u === "kilo" || u === "kilos") return { qty: val * 1000, unit: "g" };
      if (u === "g" || u === "gr") return { qty: val, unit: "g" };
      if (u === "ml") return { qty: val, unit: "ml" };
      return { qty: val * 1000, unit: "ml" };
    }
  }

  // Unidades contáveis: "12 rolos", "30 ovos", "20 unidades", "c/ 12"
  const countMatch = norm.match(/\b(\d{1,3})\s*(rolos?|ovos?|unidades?|unid|un|folhas?|capsulas?|saches?)\b/);
  if (countMatch) {
    const val = Number.parseInt(countMatch[1], 10);
    if (val > 0) return { qty: val, unit: "un" };
  }

  const withCountMatch = norm.match(/\b(?:c\/|com|lv|leve)\s*(\d{1,3})\b/);
  if (withCountMatch) {
    const val = Number.parseInt(withCountMatch[1], 10);
    if (val > 0) return { qty: val, unit: "un" };
  }

  return null;
}

export function computePricePerBaseUnit(priceCents: number, pack: PackInfo | null): BaseUnitPrice | null {
  if (!pack || priceCents <= 0 || pack.qty <= 0) return null;
  const priceReais = priceCents / 100;
  if (pack.unit === "g") {
    const kg = pack.qty / 1000;
    return { value: Number((priceReais / kg).toFixed(2)), label: "R$/kg" };
  }
  if (pack.unit === "ml") {
    const liters = pack.qty / 1000;
    return { value: Number((priceReais / liters).toFixed(2)), label: "R$/L" };
  }
  return { value: Number((priceReais / pack.qty).toFixed(2)), label: "R$/un" };
}

const GLOBAL_PET_TERMS = [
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

interface CategoryTrapRule {
  queryMustContain: string[];
  queryMustNotContain: string[];
  productForbiddenTerms: string[];
}

const TRAP_RULES: readonly CategoryTrapRule[] = [
  {
    queryMustContain: ["arroz"],
    queryMustNotContain: ["arboreo", "doce", "bolinho", "farinha", "vinagre", "biscoito", "bebida"],
    productForbiddenTerms: ["arboreo", "arroz doce", "bolinho", "farinha de arroz", "vinagre", "biscoito de arroz", "bebida de arroz"],
  },
  {
    queryMustContain: ["feijao"],
    queryMustNotContain: ["broto", "bolinho", "caldo", "pronto", "enlatado", "tempero"],
    productForbiddenTerms: ["broto de feijao", "bolinho", "caldinho", "pronto para consumo"],
  },
  {
    queryMustContain: ["leite"],
    queryMustNotContain: ["condensado", "creme", "doce", "coco", "po", "fermentado", "vegetal", "aveia", "amendoa", "soja", "achocolatado", "composto"],
    productForbiddenTerms: [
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
    ],
  },
  {
    queryMustContain: ["cafe"],
    queryMustNotContain: ["capsula", "soluvel", "descafeinado", "cappuccino", "filtro", "coador", "cafeteira"],
    productForbiddenTerms: ["capsula", "capsulas", "dolce gusto", "nespresso", "cappuccino", "filtro de papel", "coador", "cafeteira", "licor"],
  },
  {
    queryMustContain: ["oleo"],
    queryMustNotContain: ["azeite", "coco", "girassol", "canola", "milho", "corporal", "essencial", "motor", "peroba"],
    productForbiddenTerms: ["oleo corporal", "oleo de peroba", "oleo essencial", "oleo capilar", "oleo para motor", "oleo bronzeador"],
  },
  {
    queryMustContain: ["acucar"],
    queryMustNotContain: ["mascav", "demerara", "confeiteiro", "cristal", "baunilha", "esfoliante"],
    productForbiddenTerms: ["esfoliante", "bala", "calda", "algodao doce"],
  },
  {
    queryMustContain: ["frango"],
    queryMustNotContain: ["empanado", "nuggets", "hamburguer", "salsicha", "caldo", "tempero", "lasanha"],
    productForbiddenTerms: ["caldo de galinha", "caldo sabor", "tempero", "salsicha", "nuggets", "lasanha"],
  },
  {
    queryMustContain: ["detergente"],
    queryMustNotContain: ["lava loucas", "pastilha", "maquina", "roupa"],
    productForbiddenTerms: ["lava-roupas", "lava roupas", "pastilha"],
  },
  {
    queryMustContain: ["sabao"],
    queryMustNotContain: ["barra", "liquido", "pedra", "coco"],
    productForbiddenTerms: ["sabonete", "amaciante"],
  },
  {
    queryMustContain: ["papel higienico"],
    queryMustNotContain: ["toalha", "aluminio", "manteiga", "filme"],
    productForbiddenTerms: ["papel toalha", "papel aluminio", "papel manteiga", "lenco umedecido"],
  },
];

function containsTerm(haystack: string, term: string): boolean {
  const padded = ` ${haystack} `;
  return padded.includes(` ${term} `) || (term.includes(" ") && haystack.includes(term));
}

export function hasExcludedTrap(queryNorm: string, productNorm: string, categoryNorm = ""): boolean {
  const combined = `${productNorm} ${categoryNorm}`.trim();

  // Pet food nunca deve aparecer se o usuário não pediu termos pet
  const queryHasPet = GLOBAL_PET_TERMS.some((t) => containsTerm(queryNorm, t));
  if (!queryHasPet && GLOBAL_PET_TERMS.some((t) => containsTerm(combined, t))) {
    return true;
  }

  // Regras específicas por alimento/produto
  for (const rule of TRAP_RULES) {
    const matchesQuery = rule.queryMustContain.every((t) => queryNorm.includes(t));
    if (!matchesQuery) continue;

    const userAskedException = rule.queryMustNotContain.some((t) => queryNorm.includes(t));
    if (userAskedException) continue;

    if (rule.productForbiddenTerms.some((t) => combined.includes(t))) {
      return true;
    }
  }

  return false;
}
