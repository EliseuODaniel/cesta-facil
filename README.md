# Cesta Fácil — Comparador Inteligente de Supermercados (Curitiba-PR & Campinas-SP)

Comparador de cestas de supermercado em **Rust (`1.100.1`) + SQLite WAL/FTS5 + PWA Mobile-First**, compilado em um único binário standalone de **`8,09 MB`** (`cesta-curitiba.exe`):

- **App do Consumidor (`/`):** PWA calmo e didático com **Assistente Inteligente** (camada LLM / semântica local que interpreta pedidos naturais, escolhe produtos equivalentes mais vendidos na cidade, permite troca em 1 toque e aprende marcas/tamanhos preferidos do usuário via feedback evolutivo), comparação de mercados, checklist na loja e leitor de cupons (`Minhas Notas`). Preparado para **Capacitor / TWA** (`window.CESTA_API_BASE`).
- **Console Operacional & B2B (`/admin`):** monitoramento do motor Rust, diagnóstico multi-CEP, cadastro de feeds de afiliados, fontes de encartes IA e inteligência competitiva.

---

## Estratégia Padrão Ouro (3 Camadas + Sob Demanda)

1. **Camada 1 — Coleta Diária Rápida (`--mode hybrid`, seg–sáb 05h):** atualiza os itens de alto giro, cesta básica e árvores VTEX nível 2 + GPA + Tenda + HTML público.
2. **Camada 2 — Coleta Semanal Profunda (`--mode deep`, domingo 05h):** navega VTEX nível 3 (até 80 subcategorias), paginação estendida (`max_pages = 6..10`) e seeds expandidas com pausa educada (`>= 250ms`) para maximizar EANs sem risco de bloqueio.
3. **Camada 3 — Busca Sob Demanda (On-Demand Cache-Miss com TTL 6h):** se o usuário pesquisar ou comparar um item raro com baixa cobertura (`0` ou `1` rede no banco), o servidor consulta as lojas da cidade ao vivo em paralelo (timeout `5s`), grava no SQLite e responde em milissegundos nas consultas seguintes.
4. **Feeds Oficiais de Afiliados (`XML / CSV / .csv.gz / .xml.gz`) & Encartes IA (Backlog P0):** suporte nativo Awin/Lomadee ([`docs/AFILIADOS-AWIN-LOMADEE.md`](docs/AFILIADOS-AWIN-LOMADEE.md)) e [`BACKLOG.md`](BACKLOG.md).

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

# Coleta diaria rapida (APIs + VTEX nivel 2 + GPA + Tenda + HTML)
.\target\release\cesta-curitiba.exe crawl --city all --mode hybrid --max-pages 3

# Coleta semanal profunda (VTEX nivel 3 + paginacao estendida + delay gentil)
.\target\release\cesta-curitiba.exe crawl --city all --mode deep --max-pages 6

# Cadastrar e sincronizar Feed Afiliado (.csv.gz Awin, CSV Lomadee ou Google Shopping XML)
.\target\release\cesta-curitiba.exe feed-add --city curitiba-pr --store "Carrefour" --url "https://productdata.awin.com/.../carrefour.csv.gz"
.\target\release\cesta-curitiba.exe feed-sync --city all

# Teste local usando o Codex CLI instalado (sem gastar API HTTP externa)
$env:LLM_PROVIDER = "codex"
$env:CODEX_MODEL = "gpt-6-luna"
$env:CODEX_REASONING_EFFORT = "medium"
.\target\release\cesta-curitiba.exe serve --port 3456 --schedule-hour 5

# Producao via API HTTP (basta remover LLM_PROVIDER e definir GEMINI_API_KEY ou OPENAI_API_KEY)
# $env:GEMINI_API_KEY = "sua-chave"
```

Veja os próximos passos priorizados do projeto em [`BACKLOG.md`](BACKLOG.md).
