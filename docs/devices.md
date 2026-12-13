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
