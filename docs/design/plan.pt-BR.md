# Padwing — tablet Android como segundo monitor do Linux via Wi-Fi

Plano de execução para um agente implementador. Leia inteiro antes de começar.
Codinome do projeto: **Padwing**. Daemon: `padwingd`. Interface desktop: `padwing`. App Android: `Padwing`.

---

## 1. Objetivo e escopo

Fazer o tablet Android funcionar como um **monitor estendido real** do PC Linux, pela rede local (Wi-Fi), com a menor latência e o menor consumo de CPU/GPU/bateria possíveis.

**Dentro do escopo (v1)**
- Host Linux que cria uma saída de vídeo virtual reconhecida pelo compositor (aparece nas Configurações de Tela do KDE como um monitor comum: posicionar, escalar, girar).
- App Android que descobre o PC na rede, pareia, recebe e exibe o vídeo em tela cheia.
- Toque do tablet controlando o ponteiro/toque do PC nessa tela.
- Conexão exclusivamente por rede (TCP/UDP na LAN). Nada de USB/ADB em tempo de uso.
- Interface em pt-BR e en.

**Fora do escopo (v1)**: áudio, teclado virtual, caneta com pressão, X11, GNOME/wlroots, Windows/macOS, uso pela internet, múltiplos tablets simultâneos. A arquitetura não deve impedir nenhum deles (ver interfaces em §4).

## 2. Ambiente verificado (máquina de desenvolvimento)

| Item | Valor |
|---|---|
| Distro / kernel | Arch Linux, kernel 7.2.11 |
| Sessão | Wayland, KDE Plasma 6 (KWin), `xdg-desktop-portal-kde 6.8.1` |
| GPU | NVIDIA RTX 3060 (driver proprietário → NVENC) |
| Mídia | PipeWire 1.6.10, WirePlumber 0.5.18, GStreamer 1.28.8, FFmpeg 9.0.2 |
| Rust | via rustup (`rustc`/`cargo` presentes) |
| Rede do PC | cabo |
| CPU / RAM | 12 threads / 31 GiB |

**Já presente e suficiente para o host**: `libpipewire` 1.6.10 (com headers), FFmpeg 9.0.2 com `h264_nvenc`, `hevc_nvenc`, `av1_nvenc` e equivalentes VA-API, Docker funcional.

**Só para desenvolvimento**: `android-tools` (adb; único pacote a instalar no sistema, `sudo pacman -S --needed android-tools`). JDK e Android SDK ficam **dentro de um container Docker** de build (`android/Dockerfile`), não no sistema. GStreamer **não é usado**.

### 2.1 Requisito de distribuição: nada para o usuário final instalar por fora

O usuário final instala **um artefato por lado** e funciona. Nenhum driver, módulo de kernel, biblioteca ou plugin extra.

- **Não existe driver próprio.** A saída virtual é criada pelo KWin; não há módulo de kernel, DKMS, nem EDID.
- **Host**: binário único com tudo embutido por ligação estática — FFmpeg mínimo (só os codificadores usados), rustls, mDNS, Slint, ícones, traduções, XML dos protocolos Wayland (copiados para `host/protocols/`). Distribuído como pacote Arch e como AppImage.
- **Ligação dinâmica permitida apenas com o que todo desktop Plasma Wayland já tem e que não pode ser embutido**: `libpipewire-0.3` (fala com o daemon PipeWire da sessão e carrega plugins SPA do sistema), `libwayland-client`, `libc`, e as bibliotecas do driver de vídeo (`libnvidia-encode.so` / `libva.so`), que pertencem ao driver da GPU já instalado e são abertas com `dlopen` em tempo de execução.
- **Codificação sem GPU compatível**: codificador de software embutido (OpenH264, licença BSD, ligado estaticamente). O programa nunca falha por falta de codificador.
- **Android**: APK único. Decodificação pelo `MediaCodec` do sistema. Sem bibliotecas nativas, sem download pós-instalação.
- **Licenças**: FFmpeg compilado em modo LGPL (sem `--enable-gpl`, sem x264). Ligação estática de LGPL exige publicar o código-fonte do projeto ou os objetos para religação — registrar a escolha no README e incluir os avisos de licença no pacote.
- **Verificação automática** (Fase 6): `ldd padwingd` só pode listar as bibliotecas da lista acima; teste em container Arch limpo com Plasma, sem pacotes de desenvolvimento.

**Desconhecido — coletar na Fase 0**: modelo do tablet, versão do Android, resolução, taxa de atualização, SoC, decodificadores disponíveis (H.264/HEVC/AV1), banda Wi-Fi (5 GHz/6 GHz).

## 3. Decisões de arquitetura (e por quê)

1. **Monitor virtual pelo próprio KWin**, não por driver de kernel. Protocolo Wayland `zkde_screencast_unstable_v1` → `stream_virtual_output(nome, largura, altura, escala, cursor)`. KWin cria a saída na resolução exata do tablet e entrega os quadros via PipeWire. É o mesmo mecanismo do `krfb-virtualmonitor`. Sem módulo de kernel, sem EDID falso, sem conflito com o driver NVIDIA.
   - *Plano B*: portal `org.freedesktop.portal.ScreenCast` com `types = 4 (VIRTUAL)` e `persist_mode = 2` (diálogo só na primeira vez). Usar se o protocolo direto for negado.
   - Descartado: EVDI/DisplayLink (módulo fora da árvore, ruim com NVIDIA), VKMS (KWin não adota saída de outra placa de forma útil), dummy plug HDMI (hardware).
2. **Captura orientada a dano**. PipeWire só entrega quadro quando o conteúdo muda. Tela parada = zero codificação, zero pacotes de vídeo, CPU ~0 nos dois lados. É a principal fonte de economia.
3. **Codificação por hardware**, com abstração `Encoder`. Primeiro alvo NVENC (H.264 e HEVC). VA-API (Intel/AMD) entra pela mesma interface depois. Software (OpenH264 embutido) só como último recurso.
4. **Codec negociado**: HEVC se o tablet decodifica por hardware com baixa latência, senão H.264 High. AV1 só se os dois lados tiverem hardware. Sem quadros B, GOP infinito, IDR apenas sob demanda.
5. **Transporte próprio**: canal de controle em TCP+TLS 1.3; vídeo em UDP com fragmentação, retransmissão seletiva (NACK) com prazo de um quadro e pedido de IDR quando não der para recuperar. TCP para vídeo sofre bloqueio de cabeça de fila no Wi-Fi; WebRTC traz peso e latência de jitter buffer que não precisamos em LAN.
6. **Host em Rust**: um binário de daemon sem GC. Captura com `pipewire-rs` direto; codificação com libavcodec ligado estaticamente (FFmpeg mínimo compilado pelo `build.rs`/script do projeto, com `nv-codec-headers` e VA-API); `tokio` para rede. Sem GStreamer: menos dependências, menos memória e nada para o usuário instalar (§2.1). Interface desktop separada do daemon, para que o daemon rode sem janela.
7. **Android em Kotlin puro**: `MediaCodec` assíncrono decodificando direto num `SurfaceView`. Sem NDK/JNI: menos risco de build, e o caminho crítico (decodificação) já é hardware. Compose só nas telas fora do streaming.
8. **Descoberta por mDNS/DNS-SD** (`_padwing._tcp`). O PC anuncia, o tablet encontra. Entrada manual de IP como alternativa.
9. **Pareamento por PIN + certificado fixado**. Vídeo cifrado com AEAD usando chave derivada do TLS. LAN não é ambiente confiável.

## 4. Visão geral dos componentes

```
PC (padwingd)                                              Tablet (app Padwing)
┌──────────────────────────────────────┐               ┌─────────────────────────────────┐
│ KWin ── saída virtual ── PipeWire    │               │ NsdManager (descoberta)         │
│            │                         │               │ Controle TLS ◄──────────────────┼── TCP 47800
│   Capture (pipewire-rs, DMA-BUF)      │               │ Receptor UDP → remontagem/NACK  │◄─ UDP 47801
│            │                         │               │        │                        │
│   Encoder (NVENC, baixa latência)    │               │ MediaCodec (assíncrono, HW)     │
│            │                         │               │        │                        │
│   Packetizer + pacing + AEAD ────────┼── UDP 47801 ─►│ SurfaceView (tela cheia)        │
│   Controle TLS ──────────────────────┼── TCP 47800 ─►│ Toque → eventos de entrada ─────┼─► controle
│   Input (fake_input do KWin)         │               │                                 │
│   mDNS (_padwing._tcp)                  │               │                                 │
│   D-Bus org.padwing.Daemon ◄── padwing (interface/bandeja) │                                 │
└──────────────────────────────────────┘               └─────────────────────────────────┘
```

Traits/interfaces do host (cada uma com uma implementação na v1, desenhadas para trocar):
- `VirtualDisplay` — cria/destrói a saída, devolve o nó PipeWire e a geometria global. Impl.: `KwinScreencast`, `PortalScreencast`.
- `Encoder` — `configure(codec, w, h, fps, bitrate)`, `set_bitrate()`, `force_idr()`. Impl.: `AvNvenc`, `AvVaapi`, `OpenH264Soft`.
- `InputSink` — toque/ponteiro absolutos na geometria da saída. Impl.: `KwinFakeInput`, `PortalRemoteDesktop`.
- `Transport` — envio de quadros e recepção de feedback.

## 5. Estrutura do repositório

```
screen-mirror/
├── PLAN.md
├── README.md
├── docs/
│   ├── protocol.md            # especificação normativa do protocolo (§7)
│   └── test-vectors/          # binários + JSON usados pelos testes dos dois lados
├── host/                      # workspace Cargo
│   ├── Cargo.toml
│   ├── crates/
│   │   ├── padwing-proto/        # tipos, (de)serialização, packetizer, AEAD — sem I/O
│   │   ├── padwing-display/      # VirtualDisplay (KWin, portal)
│   │   ├── padwing-encode/       # Encoder (libavcodec estático, OpenH264)
│   │   ├── padwing-input/        # InputSink
│   │   ├── padwing-net/          # controle TLS, UDP, pacing, NACK, ABR, mDNS
│   │   ├── padwingd/             # binário do daemon + D-Bus
│   │   └── padwing-ui/           # binário da interface (Slint + bandeja ksni)
│   └── packaging/             # PKGBUILD, padwing.desktop, padwingd.service, ícones
└── android/                   # projeto Gradle (Kotlin, Compose)
    └── app/src/main/java/br/com/padwing/
        ├── proto/  net/  video/  input/  discovery/  pairing/  ui/
```

Iniciar git na Fase 0 (`git init`, branch `main`, commits pequenos por etapa).

## 6. Pipeline de vídeo

### 6.1 Host

Ordem de preferência, detectada em tempo de execução (tentar, medir, cair para a próxima):

Captura: stream PipeWire (`pipewire-rs`) no nó da saída virtual, negociando DMA-BUF e, como alternativa, memória compartilhada BGRx. Fila de um quadro: se o codificador estiver ocupado, o quadro novo substitui o pendente.

- **A — zero cópia**: DMA-BUF → importação como quadro de hardware (VA-API direto; em NVIDIA via EGL/CUDA) → `hevc_nvenc`/`h264_nvenc` ou `*_vaapi`.
- **B — uma cópia**: buffer BGRx em memória → `*_nvenc` com `pix_fmt` BGR0. O NVENC converte cor na GPU; **não** usar `swscale` (conversão em CPU é o que mais custa).
- **C — software**: OpenH264 embutido, com conversão BGRx→I420 por `libyuv`/SIMD. Só quando não há codificador de hardware.

Saída em Annex B, um access unit por pacote, entregue direto ao packetizer.

Parâmetros do codificador (confirmar nomes exatos com `ffmpeg -h encoder=hevc_nvenc`):
- preset mais rápido de baixa latência (`p1`–`p3`), `tune=ull`, `zerolatency=1`, `delay=0`
- `rc=cbr`, VBV de **um quadro** (`bitrate / fps`), `rc-lookahead=0`, `bf=0`
- GOP infinito (`g` muito alto, `forced-idr=1`); IDR só por `force_idr()`; SPS/PPS repetidos em cada IDR
- sem AUD, sem SEI desnecessário; fatias: uma por quadro na v1

Build do FFmpeg embutido: `--disable-everything --disable-programs --disable-doc --enable-static --disable-shared` + apenas `h264_nvenc hevc_nvenc av1_nvenc h264_vaapi hevc_vaapi`, sem demuxers/filtros. Versão fixada (tarball com hash) em `host/third_party/`.

Taxas iniciais: 1920×1200@60 → 12 Mbit/s HEVC / 18 Mbit/s H.264. 2560×1600@60 → 20 / 30 Mbit/s. O ABR ajusta entre 3 e 60 Mbit/s.

Cursor: v1 com cursor embutido no quadro (`pointer = embedded`). Etapa posterior opcional: cursor como metadado, desenhado no tablet, para reduzir latência percebida.

### 6.2 Android

- `SurfaceView` (nunca `TextureView`: custa uma composição extra) em modo imersivo, respeitando recortes.
- `MediaCodec` em **modo assíncrono**, decodificador de hardware escolhido por `MediaCodecList` (rejeitar `isSoftwareOnly`).
- `MediaFormat`: `KEY_LOW_LATENCY=1` (API 30+), `KEY_PRIORITY=0`, `KEY_OPERATING_RATE=fps`, mais as chaves de fabricante em bloco try (`vendor.qti-ext-dec-low-latency.enable`, `vendor.rtc-ext-dec-low-latency.enable`, `vendor.hisi-ext-low-latency-video-dec.video-scene-for-low-latency-req`, `vdec-lowlatency`). Chave desconhecida não pode derrubar a configuração.
- Exibir assim que decodificar: `releaseOutputBuffer(index, System.nanoTime())`. Sem fila de apresentação. Se chegarem dois quadros no mesmo vsync, descartar o mais antigo.
- `Surface.setFrameRate(fps, FIXED_SOURCE)` e escolher o modo de tela de maior taxa compatível.
- `WifiManager.WifiLock(WIFI_MODE_FULL_LOW_LATENCY)` e `FLAG_KEEP_SCREEN_ON` **só durante o streaming**; soltar ao pausar.
- Thread de recepção UDP com prioridade de exibição; buffers diretos em pool, **zero alocação por pacote** (GC no caminho crítico vira engasgo).
- Sem quadros chegando, o app não acorda nada: o decodificador fica parado e a última imagem continua na tela.

## 7. Protocolo (escrever em `docs/protocol.md` antes de codificar)

Portas padrão: TCP **47800** (controle), UDP **47801** (vídeo e feedback). Tudo little-endian. Versão do protocolo no handshake; versões incompatíveis encerram com erro claro.

### 7.1 Descoberta
Serviço DNS-SD `_padwing._tcp.local`, TXT: `v=1`, `id=<uuid do host>`, `name=<hostname>`, `fp=<8 bytes iniciais da impressão digital do certificado>`. Tablet usa `NsdManager`. Host usa `mdns-sd` (crate), anunciando só em interfaces de LAN (ignorar docker/virbr).

### 7.2 Pareamento e sessão
1. Tablet abre TLS 1.3 (rustls no host). Certificados autoassinados dos dois lados, gerados na primeira execução.
2. Não pareado: host mostra **PIN de 6 dígitos** (notificação + interface); o tablet envia prova `HMAC(PIN, exporter TLS)`. Máx. 3 tentativas, PIN expira em 60 s. Sucesso → cada lado grava a impressão digital do outro.
3. Pareado: autenticação mútua por certificado fixado, sem interação.
4. Chave do vídeo: exportador TLS (`EXPORTER-padwing-video`) → ChaCha20-Poly1305, nonce = contador do pacote.

### 7.3 Mensagens de controle (TCP, enquadradas por comprimento `u32` + tipo `u8`)
`Hello{versão, nome, modelo}` · `Caps{largura, altura, densidade, fps[], codecs[], hdr}` · `Config{codec, largura, altura, fps, bitrate, porta_udp}` · `Start` · `Stop` · `RequestIdr` · `Stats{perda, rtt, decodificação_ms, quadros_descartados}` (1 Hz) · `SetBitrate` · `Input{...}` · `Ping/Pong` (1 Hz; 3 s sem resposta = sessão morta) · `Bye{motivo}`.

### 7.4 Pacote de vídeo (UDP, carga ≤ 1200 bytes)
```
u8  tipo        (0=vídeo 1=nack 2=fec)
u8  flags       (bit0=keyframe, bit1=fim do quadro)
u16 índice do fragmento
u16 total de fragmentos
u16 reservado
u32 id do quadro
u32 timestamp de captura (µs, relógio do host)
u64 contador do pacote (nonce)
... carga cifrada + tag de 16 bytes
```
- **Remontagem**: quadro completo vai ao decodificador. Buraco → `NACK{id do quadro, lista de fragmentos}` imediato; o host retransmite de um buffer circular de ~200 ms. Um NACK por quadro, repetido no máximo 2×.
- **Prazo**: quadro incompleto após `max(1 intervalo de quadro, 2×RTT)` é descartado → `RequestIdr`. Enquanto o IDR não chega, manter a última imagem (não mostrar quadro corrompido).
- **Pacing**: o host espalha os fragmentos de um quadro ao longo de ~¼ do intervalo; IDRs grandes em rajada são a principal causa de perda no Wi-Fi.
- **ABR**: perda > 2% ou RTT crescendo → −15% de bitrate; 5 s limpos → +5% até o teto.
- **FEC** (tipo 2): reservado, não implementar na v1.

### 7.5 Entrada
`Input{tipo: toque_baixo|toque_move|toque_cima|cancelar, id do ponteiro, x, y}` com x,y normalizados em `u16` (0–65535) sobre a área do vídeo. O host converte para coordenada global usando a geometria da saída virtual. Eventos de movimento são agregados por quadro no tablet (não enviar 240 eventos/s).

## 8. Design de interface e experiência

### 8.1 Princípios
1. **Zero toque no dia a dia.** Abrir o app no tablet já reconecta ao último PC. A interface só aparece quando há decisão a tomar.
2. **Um monitor, não um app.** Depois de conectado, nada sobre o vídeo. Posição e escala ficam onde o usuário já procura: Configurações de Tela do KDE.
3. **Estado sempre legível.** Em qualquer momento o usuário sabe: procurando, conectando, ativo, instável, desconectado — e o que fazer.
4. **Erro diz a causa e a ação.** Nunca "Falha na conexão". Sempre "O PC e o tablet estão em redes diferentes. Conecte os dois ao mesmo Wi-Fi."
5. **Poucas escolhas.** Três perfis de qualidade em vez de bitrate/codec/preset. Ajuste fino fica em "Avançado".

### 8.2 Identidade visual (tokens — usar os mesmos valores nos dois apps)
- Tema escuro por padrão (tablet ao lado do monitor não pode ofuscar; preto real economiza bateria em OLED). Tema claro segue o sistema no desktop.
- Cores: fundo `#0B0D10`, superfície `#14181D`, superfície elevada `#1C2229`, borda `#2A323B`, texto `#E8ECF1`, texto secundário `#9AA5B1`, destaque `#4C9FFF`, sucesso `#3DD68C`, atenção `#F5B83D`, erro `#FF5D5D`. Contraste mínimo 4,5:1 em texto.
- Tipografia: fonte do sistema (Roboto no Android, fonte do Plasma no desktop). Escala 12 / 14 / 16 / 20 / 28 / 40. PIN e métricas em algarismos tabulares.
- Espaçamento em múltiplos de 8; raio 12 (cartões) e 24 (botões pílula). Alvo de toque mínimo 48 dp.
- Movimento: 200 ms, curva padrão de desaceleração; respeitar "reduzir animações". Nenhuma animação em laço durante o streaming.
- Ícone: dois retângulos sobrepostos (monitor + tablet) com o menor em destaque. Monocromático na bandeja.
- Estado nunca só por cor: sempre ícone + texto.

### 8.3 App Android — telas

1. **Início / descoberta** (paisagem e retrato)
   - Título "Conectar a um computador". Lista de PCs encontrados: nome, ícone, "Pareado" ou "Novo". Um toque conecta.
   - Enquanto procura: indicador discreto + "Procurando na rede *NomeDoWiFi*…".
   - Depois de 6 s sem achar: painel "Não encontrou?" com três verificações (mesmo Wi-Fi; Padwing aberto no PC; firewall) e botão "Digitar endereço IP".
   - Se existe PC pareado visível: conecta sozinho após contagem de 2 s com botão "Cancelar".
2. **Pareamento**: "Digite o código mostrado no computador". Seis caixas grandes, teclado numérico, envio automático no sexto dígito. Erro: caixas tremem uma vez + "Código incorreto. Restam 2 tentativas."
3. **Conectando**: tela preta, nome do PC e etapa atual em texto pequeno ("Criando tela…", "Iniciando vídeo…"). Some sozinha no primeiro quadro, com esmaecimento de 200 ms.
4. **Streaming**: vídeo em tela cheia, imersivo, sem nenhum elemento sobreposto.
   - **Painel rápido**: toque com três dedos (ou deslizar da borda superior) abre uma barra flutuante por 4 s: indicador de qualidade da conexão (3 níveis), latência em ms, perfil (Automático / Nitidez / Fluidez), "Toque: ligado/desligado", "Desconectar".
   - **Instabilidade**: selo pequeno no canto por no máximo 3 s ("Conexão instável"). Nunca diálogo modal.
   - **Queda**: última imagem escurecida a 40% + "Reconectando…" com tentativa automática (recuo exponencial até 5 s). Após 30 s: "Voltar ao início".
5. **Ajustes**: perfil padrão, "Conectar automaticamente", "Manter proporção / Preencher", computadores pareados (remover), Avançado (codec, taxa de quadros, bitrate máximo, sobreposição de estatísticas), Sobre.

### 8.4 Desktop Linux — bandeja + janela compacta

- **Ícone na bandeja** (StatusNotifierItem) com três estados: inativo, aguardando, conectado. Clique abre a janela; menu de contexto: Pausar, Desconectar, Configurações de Tela, Sair.
- **Janela compacta** (~380×520, uma coluna):
  - Sem tablet: ilustração simples + "Abra o Padwing no tablet. Os dois precisam estar na mesma rede." + nome do PC e IP para conferência.
  - Pareando: PIN em tamanho 40, contagem regressiva em anel, "Cancelar". Também como notificação do sistema.
  - Conectado: cartão do tablet (nome, resolução, Hz), interruptor "Padwing ativa", seletor de posição (Esquerda / Direita / Acima / Abaixo do monitor principal, aplicado via `kscreen-doctor`), botão "Mais opções de tela…" que abre as Configurações do KDE, perfil de qualidade, linha de métricas (latência, Mbit/s, quadros/s).
  - Configurações: iniciar com a sessão, conectar automaticamente a tablets pareados, tablets pareados (remover), Avançado (codificador, portas, registro).
- Notificações só para: pedido de pareamento, tablet conectado, tablet desconectado inesperadamente.
- A janela não precisa estar aberta para nada funcionar. Fechar a janela não encerra o daemon.

### 8.5 Acessibilidade e texto
- TalkBack/Orca: todo controle com rótulo; estados anunciados.
- Texto em `strings.xml` (pt-BR e en) e arquivos de tradução do Slint. Frases curtas, voz ativa, sem jargão ("codec", "bitrate" só em Avançado).
- Funcionar com fonte do sistema em 130%.

## 9. Metas de desempenho (critérios de aceite da Fase 6)

| Métrica | Meta |
|---|---|
| Latência tela-a-tela, 60 qps, Wi-Fi 5 GHz | mediana ≤ 50 ms, p95 ≤ 80 ms |
| `padwingd` com tela parada | < 1% de um núcleo, 0 pacotes de vídeo |
| `padwingd` em 60 qps contínuos (caminho A ou B) | < 10% de um núcleo, < 100 MB de RAM |
| Interface desktop fechada | 0 CPU (processo pode nem existir) |
| App Android em 60 qps | decodificação por hardware, < 15% de CPU total, 0 GC por quadro |
| App Android com tela parada | sem atividade de decodificador; só ping de 1 Hz |
| Reconexão após queda curta do Wi-Fi | < 2 s, sem interação |
| Recuperação de perda de pacote isolado | sem artefato visível (NACK dentro do prazo) |
| Primeiro quadro após tocar em "Conectar" (já pareado) | < 1,5 s |

## 10. Fases de execução

Cada fase termina com: testes passando, critério de aceite demonstrado, commit. Não avançar com critério pendente — registrar o bloqueio e a alternativa escolhida no README.

### Fase 0 — Validação dos riscos (sem escrever o produto)
1. `git init`. Pedir ao usuário para instalar `android-tools` e ativar a depuração sem fio no tablet (**apenas para desenvolvimento**). Criar `android/Dockerfile` com JDK 21 + Android SDK para o build do APK.
2. Coletar do tablet via adb: modelo, API, `wm size`, `wm density`, taxas de atualização, lista de decodificadores (`dumpsys media.player` ou app de teste). Registrar em `docs/devices.md`.
3. Provar a saída virtual: programa Rust mínimo chamando `zkde_screencast_unstable_v1` direto (XML copiado do repositório `plasma-wayland-protocols` para `host/protocols/`) e confirmar que o KDE lista o novo monitor.
   - **Verificar**: KWin restringe esse protocolo a executáveis com arquivo `.desktop` contendo `X-KDE-Wayland-Interfaces=zkde_screencast_unstable_v1,org_kde_kwin_fake_input`. Confirmar se um `.desktop` em `~/.local/share/applications` apontando para o caminho absoluto do binário basta. Se não, usar o Plano B (portal).
   - **Verificar**: assinatura atual de `stream_virtual_output` / `stream_virtual_output_with_description` na versão instalada.
4. Provar a codificação: programa Rust mínimo lendo o nó PipeWire e codificando com `hevc_nvenc` nos caminhos A e B, descartando a saída. Medir CPU com `pidstat`. Anotar qual caminho funciona neste KWin+NVIDIA e os nomes reais das opções. Provar também o build estático mínimo do FFmpeg e conferir com `ldd`.
5. Provar a entrada: enviar um toque sintético por `org_kde_kwin_fake_input` na geometria da saída virtual.

**Aceite**: `docs/spike.md` com o que funcionou, comandos exatos e a decisão A/B e direto/portal. Se o item 3 falhar nos dois caminhos, **parar e reportar ao usuário**.

### Fase 1 — Esqueleto de ponta a ponta
- `padwing-proto` com mensagens de controle e testes. `padwingd` mínimo: cria a saída, codifica, envia access units por **TCP simples** (sem cifra, IP fixo por argumento).
- App Android mínimo: conecta por IP, `MediaCodec` → `SurfaceView`.

**Aceite**: arrastar uma janela para o tablet e vê-la em movimento. Latência ainda não importa.

### Fase 2 — Transporte de vídeo definitivo
- Packetizer UDP, remontagem, NACK, prazo, pedido de IDR, pacing, ABR, `Stats`.
- Vetores de teste compartilhados (`docs/test-vectors`) validados por testes em Rust **e** Kotlin.
- Teste de perda com `tc qdisc add dev <if> root netem loss 2% delay 5ms 2ms`.

**Aceite**: com 2% de perda simulada, imagem sem artefato persistente; metas de latência de §9 medidas (método em §11).

### Fase 3 — Descoberta, pareamento, segurança, reconexão
- mDNS nos dois lados, TLS com certificados fixados, PIN, AEAD no vídeo, armazenamento (`~/.local/share/padwing/` com permissão 600; Android Keystore + DataStore).
- Reconexão automática, tratamento de troca de rede, suspensão do PC e do tablet.

**Aceite**: instalação limpa → parear → fechar e reabrir o app → conecta sozinho em < 1,5 s. Dispositivo não pareado não recebe vídeo.

### Fase 4 — Entrada por toque
- Toque único e multitoque → `KwinFakeInput`. Mapeamento correto com escala e rotação da saída. Interruptor "Toque: ligado/desligado".

**Aceite**: clicar, arrastar janela e rolar com dois dedos no tablet, com alvo preciso nos quatro cantos.

### Fase 5 — Interface completa
- Android: todas as telas de §8.3 em Compose, tokens de §8.2, pt-BR/en, TalkBack.
- Desktop: `padwing-ui` (Slint) + bandeja (`ksni`) falando com `padwingd` por D-Bus (`org.padwing.Daemon`: estado, PIN, parear, desconectar, perfil, posição). Notificações via portal.
- Revisão de experiência: percorrer cada estado e cada erro de §8 e comparar com o texto especificado.

**Aceite**: usuário novo conecta sem ler instrução; todos os estados de erro mostram causa + ação.

### Fase 6 — Desempenho, robustez e empacotamento
- Medir tudo de §9; perfilar (`perf`, Android Studio Profiler / `dumpsys gfxinfo`); remover cópias e alocações.
- Testes de resistência: 2 h contínuas; 50 ciclos de desconectar/reconectar; suspender/retomar; girar o tablet; mudar resolução.
- Empacotar: `PKGBUILD` e AppImage, `padwingd.service` (systemd de usuário), `padwing.desktop`, regra de firewall documentada (TCP 47800, UDP 47801, mDNS 5353). APK de release assinado (chave gerada localmente, fora do git).
- Conferir §2.1: `ldd` dentro da lista permitida; instalar e rodar em container/VM Arch limpo com Plasma, sem pacotes de desenvolvimento; forçar o caminho C (sem GPU) e confirmar que ainda transmite.
- README com instalação e solução de problemas.

**Aceite**: tabela de §9 preenchida com valores medidos; sem vazamento de memória em 2 h.

## 11. Como medir

- **Latência tela-a-tela**: página com cronômetro em milissegundos visível no monitor principal e na saída virtual ao mesmo tempo; filmar ambos a 240 qps; diferença média de 30 amostras.
- **Latência por etapa**: timestamp de captura no pacote → o tablet registra recepção, fim de decodificação e apresentação; relógio sincronizado pelo `Ping/Pong`. Expor na sobreposição de estatísticas.
- **CPU**: `pidstat -p $(pidof padwingd) 1` em três cenários (parado, digitando, vídeo 60 qps). Android: `adb shell top -p <pid>` e `dumpsys gfxinfo`.
- **Rede**: contadores do próprio protocolo + `iperf3` para conhecer o teto do Wi-Fi.

## 12. Riscos e saídas

| Risco | Sinal | Saída |
|---|---|---|
| KWin nega o protocolo direto | erro de permissão no bind | portal ScreenCast (`types=4`, `persist_mode=2`) + portal RemoteDesktop para entrada |
| DMA-BUF → NVENC não negocia | caminho A falha na importação do quadro | caminho B (uma cópia); custo esperado de poucos % de CPU |
| Saída virtual com resolução fixa pelo portal | tamanho diferente do tablet | escalar no tablet com proporção mantida; preferir protocolo direto |
| Decodificador do tablet segura quadros | latência de decodificação > 30 ms | chaves de fabricante de §6.2; trocar para H.264; reduzir resolução |
| Wi-Fi 2,4 GHz ou congestionado | perda > 5%, RTT instável | ABR desce; avisar no painel "Use Wi-Fi de 5 GHz para melhor imagem" |
| mDNS bloqueado (isolamento de cliente no roteador) | lista vazia | entrada manual de IP; texto de ajuda explica |
| Firewall do PC | conexão recusada/sem resposta | interface detecta porta fechada e mostra o comando para liberar |

## 13. Regras para o agente executor

- Seguir as fases em ordem. A Fase 0 decide caminhos; não pular.
- Nenhuma dependência de execução nova fora da lista de §2.1. Precisou de biblioteca? Ligar estaticamente ou não usar.
- Tudo marcado **Verificar** deve ser confirmado na máquina (`ffmpeg -h encoder=...`, XML do protocolo, documentação da versão) antes de virar código. Este plano foi escrito sem executar esses testes.
- Comandos com `sudo` e instalação de pacotes: pedir ao usuário.
- Não usar USB/ADB como transporte do produto; só como ferramenta de desenvolvimento.
- Não adicionar dependência pesada sem justificar no commit (sem Electron, sem WebRTC, sem FFmpeg embutido no APK).
- Sem telemetria e sem chamadas para a internet. O produto funciona 100% em LAN.
- Especificação do protocolo (`docs/protocol.md`) é a fonte da verdade; mudou o código, mudou o documento e os vetores de teste no mesmo commit.
- Reportar ao fim de cada fase: o que foi feito, o que foi medido, o que ficou pendente.
