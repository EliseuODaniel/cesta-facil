# Cesta Fácil — Comparador Inteligente de Supermercados (Curitiba-PR & Campinas-SP)

Comparador de cestas de supermercado em **Rust (`1.100.1`) + SQLite WAL/FTS5 + PWA Mobile-First**, compilado em um único binário standalone de **`8,09 MB`** (`cesta-curitiba.exe`):

- **App do Consumidor (`/`):** PWA calmo e didático para usuários comuns (`Lista` com autocomplete, `Onde Comprar` com comparação e checklist na loja, e `Minhas Notas` para cupons fiscais), preparado para empacotamento mobile com **Capacitor / TWA** (`window.CESTA_API_BASE`).
- **Console Operacional & B2B (`/admin`):** monitoramento do motor Rust, diagnóstico multi-CEP, cadastro de feeds de afiliados, fontes de encartes IA e inteligência competitiva.

---

## Camadas de Captura de Preços

1. **Coletor Direto APIs + Tabloides HTML (18 redes automatizadas):**
   - **VTEX Intelligent Search + Árvore Nível 2:** Festval, Super Muffato, Angeloni, Atacadão, Sam's Club, Savegnago, Covabra, Pague Menos, Oba Hortifruti e Giga Atacado.
   - **API Pública GPA (Pão de Açúcar):** busca paginada em Curitiba e Campinas.
   - **API REST Pública Tenda Atacado:** departamentos + termos expandidos.
   - **HTML Público:** Jacomar (`/ofertas`), Higa Atacado (`/`) e Tauste (`/campinas1/`).
2. **Feeds Oficiais de Afiliados (`XML / CSV / .csv.gz / .xml.gz`):**
   - Suporte nativo à descompressão Gzip (`flate2`) e colunas **Awin**, **Lomadee (PT-BR)**, Rakuten e Google Shopping XML, com cache condicional `ETag` + `SHA-256`.
   - Veja o passo a passo completo em [`docs/AFILIADOS-AWIN-LOMADEE.md`](docs/AFILIADOS-AWIN-LOMADEE.md).
3. **Extrator Automático de Encartes via IA (`Gemini 2.5 Flash-Lite` / `OpenAI`) — [Backlog P0](BACKLOG.md):**
   - Motor pronto em `rust/src/flyers.rs` (dedup por `SHA-256`), aguardando apenas `GEMINI_API_KEY` + mapeamento semanal das URLs em [`BACKLOG.md`](BACKLOG.md).
4. **Leitor Voluntário de NFC-e (Crowdsourced):**
   - Leitor de QR Code / XML / texto na aba *Minhas Notas* que atualiza preços de redes físicas sem API pública.

---

## Cobertura Real Medida no Banco (`crawl --mode hybrid --max-pages 3`)

| Cidade | Redes Automatizadas | SKUs Ativos | EANs Únicos | EANs em 2+ Redes |
| :--- | :--- | ---: | ---: | ---: |
| **Curitiba - PR** (`80010-000`) | **7 redes** (**Festval**, **Super Muffato**, **Angeloni**, **Atacadão**, **Sam's Club**, **Pão de Açúcar**, **Jacomar**) | **14.543** | 9.567 | **1.838** |
| **Campinas - SP** (`13010-000`) | **11 redes** (**Savegnago**, **Covabra**, **Pague Menos**, **Oba Hortifruti**, **Atacadão**, **Sam's Club**, **Giga Atacado**, **Pão de Açúcar**, **Tenda Atacado**, **Higa Atacado**, **Tauste**) | **17.223** | 10.893 | **2.193** |
| **Total no Catálogo** | **18 redes automatizadas** | **31.766** | 14.943 | **6.465** |

---

## Comandos Principais (em `rust/`)

```powershell
# Rodar testes e compilar release
cargo test
cargo build --release

# Coleta expandida (APIs + VTEX nivel 2 + GPA + Tenda + HTML)
.\target\release\cesta-curitiba.exe crawl --city all --mode hybrid --max-pages 3

# Cadastrar e sincronizar Feed Afiliado (.csv.gz Awin, CSV Lomadee ou Google Shopping XML)
.\target\release\cesta-curitiba.exe feed-add --city curitiba-pr --store "Carrefour" --url "https://productdata.awin.com/.../carrefour.csv.gz"
.\target\release\cesta-curitiba.exe feed-sync --city all

# Subir PWA Consumidor (/) + Painel B2B (/admin) + Scheduler diario as 05:00
.\target\release\cesta-curitiba.exe serve --port 3456 --schedule-hour 5
```

Veja os próximos passos priorizados do projeto em [`BACKLOG.md`](BACKLOG.md).
