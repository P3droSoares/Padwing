# Dispositivos testados

## Samsung Galaxy Tab S6 (SM-T865), coletado em 13/12/2026 via adb

| Item | Valor |
|---|---|
| Android | 12 (API 32), build `T865XXU6DXE2` |
| SoC | Qualcomm Snapdragon 855 (`SM8150`, `msmnile`) |
| Tela | 2560×1600 (nativa em retrato 1600×2560), 360 dpi, só 60 Hz |
| Wi‑Fi | 802.11ac 5 GHz, enlace 866 Mbit/s, RSSI −40 dBm |
| Decodificadores HEVC | `OMX.qcom.video.decoder.hevc` (hardware, até 8192×4320, 480 qps), `c2.android.hevc.decoder` (software) |
| Decodificadores H.264 | `OMX.qcom.video.decoder.avc` (hardware), `c2.android.avc.decoder` (software) |
| Chaves de baixa latência | Qualcomm: `vendor.qti-ext-dec-low-latency.enable`, `vendor.qti-ext-dec-picture-order.enable` (o app já envia as duas) |

Escala esperada da saída virtual: 360 dpi ÷ 160 = 2,25. A área útil no
desktop fica em cerca de 1138×711 pontos lógicos na horizontal.

### Rede em que foi testado

Wi‑Fi 5 GHz (PC e tablet no mesmo roteador) e ancoragem USB (ping de ~1 ms).
Com o PC atrás de um segundo roteador com NAT, o tablet não alcança o PC e o
mDNS não atravessa: os dois precisam estar na mesma rede, ou use a ancoragem
USB.

## TV Samsung QN55QN83BAGXZD (Neo QLED 2022), coletado em 13/12/2026

| Item | Valor |
|---|---|
| Sistema | Tizen 6.5, firmware T-PTMUABC-1722.1, Chromium 85 (web app), CPU armv7 |
| Tela | 3840×2160, 60 Hz no modo de app |
| API de vídeo | Samsung WASM Player (`ElementaryMediaStreamSource`), `LatencyMode::kUltraLow` disponível |
| Decodificação (MSE) | HEVC até 2160p60, H.264, Opus; PCM S16 pelo WASM Player (`audio/webm; codecs="pcm"`) |
| Rede no WASM | TCP, UDP e broadcast funcionam; `poll` e `SO_RCVTIMEO` funcionam; `fcntl(F_SETFL, O_NONBLOCK)` aborta o runtime |
| Instalação | Modo Desenvolvedor (Apps → Configurações de aplicativos → 12345), certificado genérico do Tizen aceito, sem conta Samsung |

Medido pelo app (estatísticas do próprio cliente, não câmera):

| Teste | Resultado |
|---|---|
| Sonda de rede (Wi‑Fi, PC e TV no mesmo roteador) | conexão TCP 5 ms, RTT 1,0–1,7 ms |
| 1080p60 HEVC, área de trabalho | 60 qps estáveis, atraso estimado captura→tela 2–17 ms, 0 quadros perdidos |
| Som PCM 48 kHz estéreo | ~1 pacote perdido a cada poucos segundos (5 ms de silêncio cada); qualidade ainda não avaliada de ouvido |
| Rede congestionada (ping ao roteador 50–290 ms) | continua a 60 qps, atraso estimado até ~130 ms |

Ainda não medido: atraso com câmera (foto da tela do PC e da TV juntas),
controles reais pareados com a TV, 4K.
