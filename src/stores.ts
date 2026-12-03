export interface StoreConfig {
  id: string;
  name: string;
  baseUrl: string;
  city: string;
  postalCode: string;
  regionStrategy: "query" | "cookie";
  hideUnavailableItems: boolean;
  maxConcurrency: number;
  minDelayMs: number;
}

export const CURITIBA_STORES: readonly StoreConfig[] = [
  {
    id: "muffato",
    name: "Super Muffato",
    baseUrl: "https://www.supermuffato.com.br",
    city: "Curitiba",
    postalCode: "80010000",
    regionStrategy: "query",
    hideUnavailableItems: true,
    maxConcurrency: 3,
    minDelayMs: 120,
  },
  {
    id: "angeloni",
    name: "Angeloni",
    baseUrl: "https://www.angeloni.com.br/super",
    city: "Curitiba",
    postalCode: "80010000",
    regionStrategy: "query",
    hideUnavailableItems: true,
    maxConcurrency: 3,
    minDelayMs: 120,
  },
  {
    id: "festval",
    name: "Festval",
    baseUrl: "https://www.festval.com",
    city: "Curitiba",
    postalCode: "80010000",
    regionStrategy: "cookie",
    hideUnavailableItems: false,
    maxConcurrency: 3,
    minDelayMs: 120,
  },
  {
    id: "atacadao",
    name: "Atacadão",
    baseUrl: "https://www.atacadao.com.br",
    city: "Curitiba",
    postalCode: "80010000",
    regionStrategy: "query",
    hideUnavailableItems: true,
    maxConcurrency: 3,
    minDelayMs: 120,
  },
] as const;

export const CESTA_BASICA_QUERIES: readonly string[] = [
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
] as const;
