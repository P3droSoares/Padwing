# Padwing

Use um tablet Android como **segundo monitor** do seu PC Linux pelo Wi‑Fi.
O tablet aparece no KDE como um monitor de verdade: dá para arrastar janelas
para ele, mudar a posição nas Configurações de Tela e usar o toque.

- **Latência baixa:** vídeo HEVC/H.264 pelo codificador da placa de vídeo
  (NVENC), UDP com retransmissão seletiva e decodificação de baixa latência
  no tablet.
- **Leve:** com a tela parada, nada é codificado nem enviado (0,6% de um
  núcleo no PC). Em movimento a 60 qps, cerca de 9% de um núcleo. Veja
  [results.md](results.md).
- **Nada para instalar por fora:** um binário no Linux e um APK no tablet.
  FFmpeg/NVENC e o codificador por software (OpenH264) vão embutidos. O
  driver NVIDIA, se existir, é usado; sem ele o Padwing codifica por software.
- **TV Samsung também (experimental):** um app Tizen transforma uma TV
  Samsung (2021 ou mais nova) em mais um monitor, com o som do PC e
  controles de videogame. Veja [tv-setup.md](tv-setup.md) (em inglês).
- **Seguro:** pareamento por código de 6 dígitos e TLS 1.3 com certificados
  fixados. O vídeo é cifrado com AES‑256‑GCM, e nada sai da sua rede local.

## Requisitos

| PC | Tablet |
|---|---|
| KDE Plasma 6 em **Wayland** (KWin), PipeWire | Android 10 ou mais novo |
| Placa NVIDIA (opcional, recomendada) | Mesma rede Wi‑Fi do PC (5 GHz recomendado) |

## Instalação

### PC (Linux)

Com o pacote `padwing-linux-x86_64-<versão>.tar.gz`:

```bash
tar xf padwing-linux-x86_64-0.1.0.tar.gz
cd padwing-0.1.0
./install.sh          # instala só para o seu usuário, sem sudo
```

Isso coloca o binário em `~/.local/bin/padwing`, cria a entrada "Padwing" no menu,
o ícone, o início automático do serviço e a autorização do KWin para criar a
tela virtual. Para remover: `padwing --uninstall && rm ~/.local/bin/padwing`.

No Arch Linux também dá para gerar um pacote: rode `scripts/build-release.sh`
e depois `cd packaging && makepkg -si`.

### Tablet

Copie `padwing-android-<versão>.apk` para o tablet e abra o arquivo. O Android vai pedir
permissão para instalar apps desta fonte.

## Uso

1. No PC, abra **Padwing** pelo menu. Um ícone aparece na bandeja.
2. No tablet, abra **Padwing**. O PC aparece na lista; toque nele.
3. Na primeira vez, digite no tablet o código de 6 dígitos mostrado no PC.
4. Pronto: o tablet vira um monitor. Para escolher de que lado ele fica, use
   a janela do Padwing (Esquerda/Direita/Acima/Abaixo) ou **Mais opções de
   tela…**, que abre as Configurações de Tela do KDE.

Nas próximas vezes, basta abrir o app no tablet: ele reconecta sozinho ao
último PC.

**No tablet:** toque com **três dedos** para abrir o painel rápido (qualidade
da conexão, perfil Automático/Nitidez/Fluidez, modo de toque, desconectar).
Girar o tablet recria a tela virtual na nova orientação.

**Modo de toque** (painel rápido ou Ajustes): *Dedo e caneta*, *Só caneta*
(ignora dedos e palma, bom para desenhar com S Pen) ou *Desligado* (só
visualizar). Em qualquer modo, deslizar a partir da borda abre as barras do
Android e não chega ao PC; três dedos sempre abrem o painel rápido.

**No PC:** fechar a janela não desconecta nada. O serviço continua na
bandeja. "Sair" no menu da bandeja encerra tudo.

## Firewall

O Padwing usa **TCP 47800** (controle), **UDP 47801** (vídeo) e **UDP 5353**
(mDNS, para o tablet achar o PC). Se o PC tiver firewall ativo:

```bash
# firewalld
sudo firewall-cmd --permanent --add-port=47800/tcp --add-port=47801/udp --add-service=mdns && sudo firewall-cmd --reload
# ufw
sudo ufw allow 47800/tcp && sudo ufw allow 47801/udp && sudo ufw allow 5353/udp
```

## Solução de problemas

| Sintoma | O que fazer |
|---|---|
| O PC não aparece na lista do tablet | Confira se os dois estão na mesma rede e se o Padwing está aberto no PC. Alguns roteadores bloqueiam a descoberta (isolamento de clientes, redes de convidados). Use **Digitar endereço IP**: o endereço aparece na janela do Padwing no PC. Depois da primeira conexão, o tablet lembra o endereço. |
| "O computador recusou a conexão" | O serviço não está rodando ou "Permitir conexões" está desligado na janela do Padwing. |
| "O computador não respondeu" | Quase sempre é firewall. Veja a seção acima. |
| "A identidade do computador mudou" | O Padwing foi reinstalado no PC (novo certificado). Em Ajustes no tablet, remova o PC e pareie de novo. |
| Imagem com defeitos ou travando | Prefira Wi‑Fi de 5 GHz. No painel rápido, escolha **Fluidez**. Em último caso, ligue **Modo compatível (H.264)** em Ajustes. |
| Não aparece nenhum monitor novo no KDE | Rode `padwing --install` de novo: isso refaz a autorização do KWin. É preciso estar numa sessão Plasma **Wayland**. |
| Sem placa NVIDIA | Funciona por software (H.264, até 30 qps). Gasta mais CPU. |

Para ver os registros do serviço, saia pelo menu da bandeja e rode
`padwing daemon` num terminal.

## Linha de comando

```
padwing               abre a janela (e inicia o serviço, se preciso)
padwing daemon        serviço: tela virtual, vídeo, bandeja
padwing --install     integra ao desktop (menu, início automático, autorização do KWin)
padwing --uninstall   remove a integração
```

## Compilar a partir do código

Tudo fica em `.devtools/` (sem sudo, nada instalado no sistema):

```bash
scripts/setup-dev.sh       # libclang, nasm, FFmpeg estático, JDK 21, Android SDK
scripts/build-release.sh   # gera out/padwing, o APK e o pacote .tar.gz
```

Na primeira execução, o `build-release.sh` gera a chave de assinatura do APK
em `.devtools/keystore/`. **Faça backup dela:** atualizações do app precisam
ser assinadas com a mesma chave.

Estrutura:

```
host/                    Rust (workspace)
  crates/padwing-proto      protocolo: mensagens, cifra, pacotes UDP, remontagem
  crates/padwing-display    KWin: tela virtual, captura PipeWire, toque
  crates/padwing-encode     NVENC (FFmpeg estático) e OpenH264
  crates/padwing            binário: serviço, TLS, mDNS, bandeja, D-Bus, janela Slint
android/                 app Kotlin/Compose
docs/protocol.md         especificação do protocolo v1
docs/test-vectors/       vetores usados pelos testes em Rust e Kotlin
docs/results.md          medições, decisões e pendências
docs/design/             plano original do projeto
```

Testes: `cd host && cargo test` e `cd android && ./gradlew testDebugUnitTest`.

App da TV Samsung: `scripts/setup-tv-dev.sh` e depois `tv/app/build.sh` (detalhes em [tv-setup.md](tv-setup.md)).

## Licenças

O binário Linux embute FFmpeg (LGPL 2.1+, compilado só com NVENC) e
OpenH264 (BSD‑2). O código-fonte do FFmpeg e o script exato do build estão
em `host/third_party/build-ffmpeg.sh`. O código do Padwing é MIT (veja `LICENSE`).
