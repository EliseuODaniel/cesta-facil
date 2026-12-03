# Guia Rápido: Feeds de Afiliados (Awin / Lomadee) no Cesta Fácil

Os feeds oficiais de afiliados permitem importar o catálogo completo (com nome, marca, preço, preço promocional, EAN/GTIN, estoque e link com comissão) de grandes varejistas como **Carrefour**, **Extra**, **Pão de Açúcar** e **Atacadão**, sem bloqueio de WAF/anti-bot e com **custo zero**.

O motor Rust em `rust/src/feeds.rs` suporta nativamente:
- **Descompressão automática `.gz` (`.csv.gz`, `.tsv.gz`, `.xml.gz`)** — formato padrão da Awin e Lomadee.
- **Google Shopping XML** (`<item>` / `<entry>`).
- **CSV / TSV** com colunas em inglês (Awin / Rakuten) **ou português** (`nome`, `preco_de`, `preco_por`, `codigo_barras`, `link_afiliado`, `disponivel`, etc.).
- **Cache inteligente:** envia `ETag` (`If-None-Match` -> HTTP 304) e checa `SHA-256` antes mesmo de descomprimir e gravar no banco.

---

## Passo 1 — Cadastro gratuito e aprovação nos programas
1. Crie uma conta de Publisher/Afiliado gratuita na **[Awin](https://www.awin.com/br)** e/ou **[Lomadee](https://www.lomadee.com/)**.
2. No campo de propriedade/site, informe o domínio do seu app ou site de comparação de preços em construção.
3. No diretório de anunciantes, solicite afiliação aos programas de supermercado disponíveis (ex.: **Carrefour**, **Pão de Açúcar**, **Extra**, **Atacadão**).

## Passo 2 — Gerar o link automático do Product Feed
1. Na **Awin**, acesse **Toolbox → Create-a-Feed** (ou **Product Feeds**).
2. Selecione os anunciantes aprovados (um feed por rede facilita atribuir a cidade e a loja correta no Cesta Fácil).
3. Formato recomendado: **CSV comprimido (`.csv.gz`)** ou **XML** com as colunas padrão selecionadas (`aw_product_id`, `product_name`, `search_price`, `rrp_price`, `ean`, `brand_name`, `category_name`, `in_stock`, `aw_deep_link`, `merchant_image_url`).
4. Copie a **URL de download autenticada** gerada pela plataforma (ela já traz seu token da conta).

## Passo 3 — Cadastrar no Cesta Fácil (sem código!)

### Opção A — Pela interface Web (`/admin`)
1. Abra `http://127.0.0.1:3456/admin` e vá na aba **4. Motor Rust & Multi-CEP**.
2. Na caixa **Feeds XML Google Shopping / CSV & .csv.gz (Awin / Lomadee)**:
   - Selecione a cidade desejada no topo (`Curitiba` ou `Campinas`).
   - Clique no preset correspondente (ex.: `Preset: Carrefour`).
   - Cole a URL gerada na Awin/Lomadee e clique em **Adicionar**.
3. Clique em **Sincronizar Feeds** (ou em **Sync Completo Agora**).

### Opção B — Pela linha de comando (CLI)
```powershell
cd C:\Dev\projects\cesta-curitiba-poc\rust

# Cadastrar o mesmo feed para Curitiba e Campinas (se a rede operar nas duas cidades)
.\target\release\cesta-curitiba.exe feed-add --city curitiba-pr --store "Carrefour" --url "https://productdata.awin.com/datafeed/download/apikey/SEU_TOKEN/.../carrefour.csv.gz"
.\target\release\cesta-curitiba.exe feed-add --city campinas-sp --store "Carrefour" --url "https://productdata.awin.com/datafeed/download/apikey/SEU_TOKEN/.../carrefour.csv.gz"

# Testar a sincronizacao agora
.\target\release\cesta-curitiba.exe feed-sync --city all
```

A partir do momento em que a fonte estiver cadastrada, o servidor (`serve --schedule-hour 5`) ou o comando `sync-all` sincronizam todos os feeds cadastrados automaticamente todos os dias.
