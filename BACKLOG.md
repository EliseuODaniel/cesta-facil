# Backlog do Produto — Cesta Fácil

## Prioridade P0 — Automação de Encartes Semanais com IA (Item 2)
> O motor backend de descoberta e extração já está implementado em `rust/src/flyers.rs` (com cache por `SHA-256` para não processar o mesmo PDF/imagem duas vezes) e exposto em `/admin` e na CLI (`flyer-add` / `flyer-sync`).

### O que falta fazer:
1. Configurar a variável de ambiente `GEMINI_API_KEY` (modelo padrão `gemini-2.5-flash-lite`, custo típico de ~R\$ 2 a R\$ 15/mês).
2. Mapear e cadastrar as URLs públicas de páginas de ofertas / tabloides das redes sem API JSON aberta:
   - **Curitiba-PR:** Condor, Max Atacadista, Assaí Atacadista, Rio Verde, Agricer, Ítalo Supermercados, Superdia Atacado.
   - **Campinas-SP:** Dalben Supermercados, Enxuto Supermercados, Assaí Atacadista, Supermercado Taquaral.
3. Validar precisão da extração semanal em lotes (`flyer-sync --city all`), garantindo normalização de embalagens (`5kg`, `1L`, `500g`) e validade das ofertas.

---

## Prioridade P1 — Deploy em Produção com HTTPS
1. Compilar binário release para Linux (`x86_64-unknown-linux-gnu`) e publicar em VPS econômica (1 vCPU / 1 GB RAM) ou container Docker.
2. Configurar **Caddy** como proxy reverso com HTTPS automático e domínio próprio.
3. Ativar backup diário do SQLite (`sqlite3 .backup`) e monitoramento do agendador `--schedule-hour 5`.

---

## Prioridade P2 — Empacotamento Mobile Nativo (Android / iOS)
1. Publicar versão inicial Android via **TWA (Bubblewrap)** para distribuição rápida na Play Store.
2. Envolver o PWA com **Capacitor** (apontando `window.CESTA_API_BASE` para a API Rust em HTTPS) para ganhar:
   - Leitor nativo rápido de QR Code (NFC-e) e código de barras (EAN) no iOS e Android.
   - Notificações Push (*"Sua lista da semana baixou R\$ 14 hoje"*).
   - Detecção automática da cidade por geolocalização.

---

## Prioridade P3 — Expansão Regional e B2B
1. Coleta automatizada multi-CEP (Centro, Sul, Norte, Leste) nas redes onde o preço varia por loja/bairro.
2. Enriquecimento dos feeds reais de afiliados **Awin / Lomadee** (ver `docs/AFILIADOS-AWIN-LOMADEE.md`).
3. Onboarding B2B de mercados regionais usando o painel de inteligência `/admin` e ativação de cupons patrocinados.
