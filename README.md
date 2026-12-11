# ⚡ Faísca

Biblioteca em Rust, **extremamente rápida**, para receber eventos do TikTok LIVE em tempo real (presentes, chat, curtidas, entradas, seguidores e compartilhamentos), com **contagem exata de presentes**.

Feita para jogos interativos: o espectador manda uma Rosa e o jogo reage na hora, sem contar em dobro, sem perder presente e sem disparar ação por presente antigo.

```rust
use faisca::{Event, LiveClient};

#[tokio::main]
async fn main() -> faisca::Result<()> {
    let mut live = LiveClient::builder("usuario").build()?.connect().await?;

    while let Some(ev) = live.recv().await {
        match ev {
            Event::Gift(g) => println!("{} mandou +{} {} (combo: {})", g.user.unique_id, g.delta, g.gift.name, g.total),
            Event::Chat(c) => println!("{}: {}", c.user.unique_id, c.comment),
            Event::Like(l) => println!("{} curtiu +{}", l.user.unique_id, l.count),
            _ => {}
        }
    }
    Ok(())
}
```

```bash
cargo run --release --example basico -- usuario_que_esta_ao_vivo
```

## Linha de comando, sem compilar

Para só acompanhar uma live, não precisa de Rust: baixe o executável pronto na página de [Releases](https://github.com/ferronatin/faisca/releases/latest) (`faisca-windows-x64.zip`, `faisca-linux-x64.tar.gz`, `faisca-macos-arm64.tar.gz` ou `faisca-macos-x64.tar.gz`), descompacte e rode no terminal:

```bash
faisca @usuario                       # eventos legíveis; Ctrl+C para sair
faisca @usuario --presentes           # só os presentes enviados
faisca @usuario --json > eventos.jsonl  # uma linha JSON por evento, para outro programa ler
faisca @usuario --navegador           # usa o Chrome instalado no lugar da assinatura local
faisca --ajuda                        # todas as opções
```

No Windows, abra o PowerShell na pasta descompactada e use `.\faisca.exe @usuario`. O padrão é o modo nativo (assinatura local, sem chave e sem navegador). Cada linha do `--json` tem um campo `tipo` (`presente`, `chat`, `curtida`, `entrou`, `seguiu`, `espectadores`...); nos presentes, some o `delta` para contar sem dobrar.

Com Rust instalado, dá para instalar pelo código também: `cargo install --git https://github.com/ferronatin/faisca --features cli`.

## Três modos, os três grátis e sem chave
| Modo | Como usar | Precisa de |
|---|---|---|
| **Direto** (padrão) | `LiveClient::builder("usuario")` | Nada. Usa o servidor de assinatura público do Euler Stream, sem chave (uma chave opcional só aumenta o limite) |
| **Nativo** | `LiveClient::builder("usuario").native()` | Nada. A Faísca gera o `X-Gnarly` sozinha, com a feature `native` |
| **Navegador** | `LiveClient::builder("usuario").browser()` | Só um Chrome, Edge, Chromium ou Brave instalado. **Nenhum serviço de terceiros** |

No modo navegador, a Faísca abre a live num Chrome sem janela. Quem conversa com o TikTok é o próprio site oficial, como para qualquer pessoa assistindo, e a Faísca só lê os frames do WebSocket pelo DevTools e os decodifica. Os eventos e a contagem de presentes são os mesmos do modo direto.

```rust
use faisca::{BrowserOptions, LiveClient};

// Sem janela (padrão)
let mut live = LiveClient::builder("usuario").browser().build()?.connect().await?;

// Com janela visível: se o TikTok pedir captcha, você resolve e a Faísca continua
let opts = BrowserOptions { headless: false, ..Default::default() };
let mut live = LiveClient::builder("usuario").browser_options(opts).build()?.connect().await?;
```

```bash
cargo run --release --example navegador -- usuario_que_esta_ao_vivo
```

O Chrome é encontrado sozinho (Windows, macOS e Linux) ou pela variável `FAISCA_CHROME`. Ele é fechado, e o perfil temporário apagado, quando a conexão termina.

Em algumas redes o TikTok manda um perfil de Chrome recém-criado para a tela de login (nos testes do projeto, um perfil novo caiu no login numa máquina Windows, enquanto num servidor Linux tanto um perfil novo quanto o temporário conectaram direto). Se isso acontecer, aponte `BrowserOptions::profile` para uma pasta fixa — entre no TikTok uma vez nela e as conexões seguintes reaproveitam a sessão (feche o Chrome antes de conectar):

```rust
let opts = BrowserOptions {
    profile: Some("C:/Users/voce/AppData/Local/faisca/perfil".into()),
    ..Default::default()
};
```

No exemplo, a pasta vem da variável `FAISCA_PERFIL`:

```bash
FAISCA_PERFIL=/caminho/do/perfil cargo run --release --example navegador -- usuario_que_esta_ao_vivo
```

A mensagem de erro do modo navegador diz quando a página caiu no login, em vez de só "não abriu a conexão".

## Assinatura local: X-Gnarly

Com a feature `native`, a Faísca gera a assinatura das requisições sozinha — sem servidor de assinatura e sem chave:

```toml
faisca = { version = "0.1", features = ["native"] }
```

```rust
let mut live = LiveClient::builder("usuario").native().build()?.connect().await?;
```

Também dá para usar os geradores soltos, por exemplo para assinar outra chamada da API:

```rust
use faisca::{x_bogus, x_gnarly, XBogusConfig, XGnarlyConfig};

let query = "aid=1988&app_name=tiktok_web&room_id=7351234567890123456";
let assinatura = x_bogus(query, user_agent, &XBogusConfig::default());
let gnarly = x_gnarly(query, "", user_agent, &XGnarlyConfig::default());
```

O que está aqui, em Rust puro:

- **X-Gnarly** — o token que vale hoje: registro binário com MD5 da query, do corpo e do UA, relógio em milissegundos e versão do SDK (5.3.3), cifrado com ChaCha e chave aleatória embutida no próprio token.
- **X-Bogus** — 28 caracteres (`DFS…`): dois MD5 da query, dois do corpo, um do user agent passado por RC4 e base64. Continua sendo gerado, mas o formato atual do site vai só com o literal `1` nesse campo: o TikTok parou de validá-lo.
- **Cookies de visitante** — o `ttwid` vem de `tiktok.com` e é reaproveitado por 30 minutos. É só o que a conexão precisa hoje.

### Por que `identity=anchor`

Um detalhe que custou para descobrir: o `webcast/im/fetch` só devolve o lote inicial com `identity=anchor`. Com `identity=audience` — o valor que o site manda — o TikTok valida a assinatura e responde `403` ou `200` com o corpo vazio. O padrão da Faísca já é `anchor`, e se o pedido falhar ela tenta o outro valor uma vez antes de desistir (dá para fixar manualmente em `NativeConfig::identity`). O valor que funcionou fica guardado no assinador (`NativeSigner::current_identity`), então as reconexões seguintes vão direto nele, sem gastar um pedido recusado.

### Reconexão no modo nativo

Quando o WebSocket cai, a Faísca pede de novo o `im/fetch` com o `cursor` da última mensagem recebida. O TikTok devolve exatamente o que chegou desde aquele ponto, mas **sem** o endereço do WebSocket (`push_server`) e sem os `route_params` que vão na URL dele. Por isso o `NativeSigner` faz em seguida um segundo pedido, igual ao de uma conexão nova, e entrega os dois lotes juntos: primeiro as mensagens perdidas, depois o lote novo, com endereço e parâmetros atuais. O que se repete entre os dois é descartado pelo `msg_id`, e combos abertos antes da queda continuam sendo contados sem dobrar.

### Parecer um navegador comum

A chamada `im/fetch` informa idioma, fuso, plataforma e tela, como o site faz. Os padrões são `pt-BR`, `America/Sao_Paulo`, a plataforma deduzida do user agent (`Win32` para o UA padrão) e 1536 × 864. Dá para trocar em `NativeConfig`:

```rust
use faisca::NativeConfig;

let config = NativeConfig {
    language: "en-US".into(),
    time_zone: "America/New_York".into(),
    screen: (1920, 1080),
    browser_platform: None, // deduz do user agent
    ..NativeConfig::default()
};
let live = LiveClient::builder("usuario").native_config(config).build()?;
```

Se você preferir usar uma sessão que já tenha (um navegador aberto no site, por exemplo), é só informar os cookies. O `msToken` é opcional; quando vem nos cookies, vai também na query, como o site faz:

```rust
let mut live = LiveClient::builder("usuario")
    .native_cookies("ttwid=...; msToken=...")
    .build()?
    .connect()
    .await?;
```

Como os algoritmos são cópias de código ofuscado do site, eles mudam quando o TikTok muda o SDK. A defesa é o que já está no repositório: `tests/assinatura.rs` guarda vetores gerados com relógio e sementes fixos, e os testes unitários de `src/sign/` cobrem cada peça (MD5, RC4, base64, ChaCha). Se o TikTok mudar, esses testes continuam passando e a falha aparece como recusa da assinatura na conexão — aí é trocar a constante de versão em `XBogusConfig::magic` ou em `XGnarlyConfig::version`.

```bash
cargo run --release --example assinatura --features native
```

Para saber se a assinatura ainda é aceita, sem abrir WebSocket, use o autoteste. Ele pega o `ttwid`, assina e chama o `im/fetch` de uma live pública, e depois repete o caminho da reconexão (com `cursor`). Se o TikTok mudar o SDK, a falha aparece aqui com o status e a mensagem do servidor:

```bash
cargo run --example autoteste --features native -- usuario_que_esta_ao_vivo
cargo run --example autoteste --features native -- usuario_que_esta_ao_vivo --audience  # mostra o fallback
```

## Por que a Faísca

| | Faísca | Bibliotecas comuns |
|---|---|---|
| Presente em combo | `delta` exato por evento: somou, está certo | Você precisa tratar `repeatEnd` na mão; é fácil contar em dobro |
| Mensagens duplicadas / reenviadas | Descartadas automaticamente (por `msg_id`) | Chegam repetidas |
| Contagem fora de ordem, fim repetido, progresso atrasado | Ignorados sem descontar nada | Contam errado |
| Combo que nunca recebe o fim | Fechado sozinho (`ComboTimeout`) | Fica pendurado |
| Presentes do histórico ao conectar | Ignorados por padrão | Disparam ações no jogo |
| Reconexão | Automática, com backoff, **sem contar presente em dobro** | Manual ou ausente |
| Velocidade | ~25 µs por frame com 40 mensagens (gzip + protobuf + eventos), **~1,6 milhão de eventos/s** num núcleo | Decodificam o schema inteiro |
| Pânico com dado corrompido | Nunca (testado com bytes aleatórios e gzip bomba) | — |

### Por que é rápida

- **Schema enxuto:** o protobuf do TikTok tem centenas de campos por mensagem. A Faísca só declara os que usa, e o resto é pulado sem alocar.
- **Zero cópia:** os payloads usam `bytes::Bytes`, então o frame do WebSocket é fatiado sem ser copiado.
- **Filtro antes de decodificar:** desligou o chat? A mensagem de chat nem é decodificada.
- **Fila sem perda:** os eventos vão por um canal com limite. Se o seu código atrasar, a conexão espera; nenhum evento é descartado.

## Contando presentes sem erro

Cada `GiftEvent` traz:

- `delta`: presentes **novos** neste evento;
- `total`: total do combo até agora;
- `phase`: `Single`, `ComboProgress`, `ComboEnd` ou `ComboTimeout`;
- `streak_id`: igual para todos os eventos do mesmo combo;
- `diamonds_delta()` e `diamonds_total()`.

Dois jeitos de usar, os dois corretos:

```rust
// 1) Reagir a cada presente, na hora (ex.: 1 Rosa = 1 inimigo)
if let Event::Gift(g) = &ev {
    for _ in 0..g.delta { soltar_inimigo(); }
}

// 2) Reagir uma vez por envio, no fim do combo (ex.: "Fulano mandou 37 Rosas!")
if let Event::Gift(g) = &ev {
    if g.is_final() { anunciar(&g.user.nickname, g.total, &g.gift.name); }
}
```

**Mapeie pelo `gift.id`, não pelo nome**: o nome muda com o idioma.

## Configuração

```rust
use std::time::Duration;
use faisca::{EventFilter, LiveClient};

let client = LiveClient::builder("@usuario")      // também aceita a URL da live
    .api_key("sua-chave-euler")                  // ou a variável FAISCA_API_KEY
    .filter(EventFilter { chat: false, ..EventFilter::ALL }) // só o que você usa
    .streak_timeout(Duration::from_secs(8))      // fecha combo parado
    .max_reconnects(10)
    .emit_history(false)                         // padrão
    .build()?;

let info = client.room_info().await?;            // está ao vivo? (sem conectar)
let mut live = client.connect().await?;
println!("{:?}", live.stats());                  // presentes, diamantes, duplicatas...
```

## Como funciona

**Modo direto:**

1. Descobre a sala (room id) e se o usuário está ao vivo direto no site do TikTok (API e, se falhar, o HTML da página).
2. Pede a URL assinada do WebSocket a um servidor de assinatura. O padrão é o [Euler Stream](https://www.eulerstream.com), o mesmo das outras bibliotecas, que tem plano gratuito. Dá para usar outro implementando o trait `Signer` - inclusive o [`NativeSigner`](#assinatura-local-x-gnarly), que gera `X-Gnarly` localmente.
3. Conecta, entra na sala, manda heartbeat a cada 10 s e ACK quando o servidor pede.
4. Cada frame: gzip → protobuf → remove duplicatas → rastreia combos → `Event`.

**Modo navegador:** abre `tiktok.com/@usuario/live` no Chrome, acha o WebSocket da live pelo DevTools e passa cada frame pelo mesmo passo 4. Se a página parar de receber mensagens por 90 s, ela é recarregada.

O núcleo (`Decoder`, `frame`, `GiftTracker`) não depende de rede. Compile com `default-features = false` para usá-lo sozinho, por exemplo atrás de uma ponte para **JavaScript** (napi-rs ou WASM).

## Testes

```bash
cargo test --all-features           # simulação aleatória de combos, fuzz, reconexão com queda simulada e o modo navegador de ponta a ponta com Chrome real
cargo run --release --example bench # velocidade
```

Os testes contra uma live de verdade ficam em `tests/ao_vivo.rs` e só rodam com a variável `FAISCA_TEST_USER` (alguém transmitindo agora). O do modo navegador usa também `FAISCA_PERFIL`, se você precisar de um perfil que já entrou no TikTok:

```bash
FAISCA_TEST_USER=usuario cargo test --all-features --test ao_vivo -- --nocapture
```

A CI (GitHub Actions, Ubuntu e Windows) roda `cargo fmt --check`, `clippy -D warnings`, os testes com todas as features, os builds sem rede e `cargo doc` com `-D warnings`.

## Aviso

A Faísca **não é oficial**. O TikTok não oferece API pública para lives, então a biblioteca usa o mesmo protocolo interno do site, que pode mudar sem aviso. Use com responsabilidade e respeite os termos do TikTok.

## Licença

MIT
