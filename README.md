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

## Três modos, os três grátis e sem chave
| Modo | Como usar | Precisa de |
|---|---|---|
| **Direto** (padrão) | `LiveClient::builder("usuario")` | Nada. Usa o servidor de assinatura público do Euler Stream, sem chave (uma chave opcional só aumenta o limite) |
| **Nativo** | `LiveClient::builder("usuario").native()` | Nada. A Faísca gera o `X-Gnarly` sozinha, com a feature `native` (veja os limites abaixo) |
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
- **Cookies de visitante** — `ttwid` e `msToken` vêm de `tiktok.com` e são reaproveitados por 30 minutos.

### O limite do modo nativo

A assinatura em si está correta e é aceita: com o token certo o servidor responde `200`; com token ou `msToken` errados, `403`. O que o modo nativo **não** consegue hoje é a identidade que o TikTok passou a exigir:

- o `webcast/im/fetch` devolve `200` com corpo vazio para conexões sem sessão reconhecida, mesmo com cookies de um navegador real;
- o WebSocket da live (`im-ws`) recusa o `ttwid` obtido de forma anônima (`authentication failed`), embora aceite o de um navegador.

Se você já tem os cookies de uma sessão do `tiktok.com`, dá para informá-los e evitar a coleta anônima:

```rust
let mut live = LiveClient::builder("usuario")
    .native_cookies("ttwid=...; msToken=...")
    .build()?
    .connect()
    .await?;
```

Sem esses cookies, use o modo padrão (Euler Stream), que resolve a identidade do lado do servidor.

Como os algoritmos são cópias de código ofuscado do site, eles mudam quando o TikTok muda o SDK. A defesa é o que já está no repositório: `tests/assinatura.rs` guarda vetores gerados com relógio e sementes fixos, e os testes unitários de `src/sign/` cobrem cada peça (MD5, RC4, base64, ChaCha). Se o TikTok mudar, esses testes continuam passando e a falha aparece como recusa da assinatura na conexão — aí é trocar a constante de versão em `XBogusConfig::magic` ou em `XGnarlyConfig::version`.

```bash
cargo run --release --example assinatura --features native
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
cargo test                          # 29 testes: simulação aleatória de combos, fuzz e o modo navegador de ponta a ponta com Chrome real
cargo run --release --example bench # velocidade
```

## Aviso

A Faísca **não é oficial**. O TikTok não oferece API pública para lives, então a biblioteca usa o mesmo protocolo interno do site, que pode mudar sem aviso. Use com responsabilidade e respeite os termos do TikTok.

## Licença

MIT
