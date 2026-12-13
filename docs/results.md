# Resultados: spike, medições e testes

Data: 13/12/2026. Máquina: Arch Linux, KDE Plasma 6 (Wayland), KWin com
`zkde_screencast_unstable_v1` v6, NVIDIA RTX 3060 (driver 615.78), Ryzen.
**Ainda não houve teste com um tablet físico.** O lado Android foi validado
no emulador oficial (Android 15, x86_64, perfil Pixel Tablet 2560×1600 a
320 dpi, GPU por software) e com o cliente de teste em Rust.

## 1. Fase 0: decisões do spike

| Pergunta do plano | Resultado |
|---|---|
| Protocolo direto do KWin funciona? | **Sim.** `stream_virtual_output_with_description` cria a saída "Virtual-Padwing" e devolve um nó PipeWire. A saída some quando o stream fecha. |
| Autorização do KWin | Basta um `.desktop` em `~/.local/share/applications` com `X-KDE-Wayland-Interfaces=zkde_screencast_unstable_v1,org_kde_kwin_fake_input` e `Exec=` com o caminho absoluto do binário, mais `kbuildsycoca6`. O daemon reescreve o arquivo sozinho se o binário mudar de lugar. Não foi preciso usar o portal (Plano B). |
| Caminho A (DMA-BUF) ou B (memória) | **B**: buffers memfd do PipeWire, uma cópia para o NVENC. Custo medido: 9,2% de um núcleo a 60 qps (abaixo da meta de 10%). O caminho A ficou para depois. |
| Entrada | `org_kde_kwin_fake_input` funciona. Toques no emulador viram toques no desktop: um arrasto desenha o retângulo de seleção na tela virtual. |
| FFmpeg estático | FFmpeg 9.1 só com NVENC, LGPL, sem dependências dinâmicas novas. O NVENC é carregado do driver em tempo de execução. Um patch remove o IDR forçado ao mudar o bitrate (ver `host/third_party/build-ffmpeg.sh`). |
| Codificador sem GPU | OpenH264 embutido no binário, compilado com SIMD (nasm). Limitado a 30 qps. |
| AV1 | Indisponível no NVENC da RTX 3060; o daemon detecta isso e usa HEVC. |

Achados que mudaram o código:
- **CBR gastava todo o orçamento com a tela parada** (13 Mbit/s). Trocado por VBR com qualidade constante (CQ) e teto. Tela parada com cursor: cerca de 0,5 Mbit/s.
- **Reconfigurar o bitrate no NVENC derrubava o modo CQ** quando se definia `rc_buffer_size`. Corrigido não definindo o VBV.
- **NACK de cauda medido pela idade do quadro** fazia retransmitir quadros-chave grandes, que são espaçados por mais de 4 ms. Agora conta o silêncio desde o último pacote do quadro, nos dois lados.

## 2. Metas do §9

| Métrica | Meta | Medido | Como |
|---|---|---|---|
| Latência tela-a-tela, Wi-Fi 5 GHz | mediana ≤ 50 ms | **Não medida** (falta tablet físico e câmera de 240 qps) | — |
| Captura → remontagem no cliente (loopback) | — | **3,5 ms** a 60 qps | `padwing --test-client`, relógio do Ping/Pong |
| Captura → exibição no emulador | — | 18–60 ms | latência do `Stats`. O emulador decodifica sem GPU, então não serve como referência para hardware real. |
| Daemon com tela parada (conectado) | < 1% de um núcleo, 0 pacotes | **0,6%**, 0 quadros enviados | `/proc/<pid>/stat`, 10 s |
| Daemon sem tablet | — | **0,0%**, RSS 72 MB | idem |
| Daemon a 60 qps (HEVC NVENC 1920×1200) | < 10% de um núcleo, < 100 MB | **9,2%**, RSS 340 MB | idem. Ver nota de memória abaixo. |
| Daemon a 30 qps, só software (OpenH264) | — | 63% de um núcleo, RSS 128 MB, 17 ms de captura → remontagem | `SetOption encoder software` |
| Janela desktop fechada | 0 CPU | **0**: a janela é um processo separado e só existe quando está aberta | — |
| App Android a 60 qps | decodificação por HW, 0 GC por quadro | O emulador escolhe `c2.goldfish.hevc.decoder` (HW). Caminho de pacotes sem alocação: buffers fixos, quadro decifrado direto no buffer do MediaCodec. | logcat |
| App Android com tela parada | sem decodificador ativo | Sem quadros, nada é decodificado. Só ping e Stats a 1 Hz. | — |
| Reconexão após queda curta | < 2 s, sem interação | No emulador, uma queda de TCP aos 16 s reconectou em cerca de 1 s e reaproveitou a mesma tela virtual | logs do daemon |
| Perda isolada de pacote | sem artefato | 5% de perda simulada: **0 quadros perdidos**, 4,8% dos pacotes recuperados por NACK | `LOSS=0.05 padwing --test-client` |
| Primeiro quadro após conectar (já pareado) | < 1,5 s | StreamConfig 23 ms após o Hello. Primeiro IDR em 135–170 ms (inicialização do NVENC). | logs |

**Memória:** dos cerca de 340 MB de RSS durante a transmissão, cerca de 170 MB
são mapeamentos do driver NVIDIA (`/dev/nvidiactl` e a memória fixada do
CUDA). Esse custo é fixo e aparece em qualquer programa que use o NVENC.
Outros 47 MB são os buffers de captura compartilhados com o PipeWire, e o heap
próprio do daemon fica em cerca de 30 MB. O NVENC já usa o mínimo de 4
superfícies. Quando o tablet desconecta, tudo isso é devolvido: o daemon
volta a 72 MB.

## 3. Testes executados

- `cargo test -p padwing-proto`: 11 testes de unidade, mais os vetores compartilhados.
- `./gradlew testDebugUnitTest`: os mesmos vetores (`docs/test-vectors/v1.json`) no Kotlin. Cobrem mensagens de controle, prova de pareamento, NACK e probe, e um quadro cifrado remontado fora de ordem. Um quadro adulterado é rejeitado.
- Emulador com APK de release (R8), em pt-BR:
  - tela inicial
  - IP digitado
  - PIN errado: aviso "Restam 2 tentativas"
  - PIN certo: vídeo
  - toque injetado no desktop
  - painel rápido
  - app para o segundo plano e volta duas vezes
  - reconexão automática pelo último endereço conhecido (o mDNS não atravessa o NAT do emulador)
- Daemon com cliente de teste: 60 qps, 5% de perda, software forçado.
- Janela desktop (Slint) capturada nos estados ocioso e conectado.

## 4. Pendências conhecidas

1. **Tablet físico:** medir a latência tela-a-tela com câmera (§11), o uso de CPU com `adb shell top` e `dumpsys gfxinfo`, e conferir as chaves de baixa latência do decodificador de cada fabricante. Registrar em `docs/devices.md`.
2. Testes de resistência do §10 (2 h contínuas, 50 ciclos, suspender e retomar, girar o tablet) ainda não rodaram.
3. Caminho A (DMA-BUF direto no NVENC) para reduzir a cópia restante.
4. Instalação num Arch limpo (VM) sem pacotes de desenvolvimento.
