//! Decodifica um lote salvo (resposta do servidor de assinatura) e mostra os eventos.
//! Uso: `cargo run --example decodificar -- lote.bin`
use std::time::Instant;

fn main() {
    let path = std::env::args().nth(1).expect("caminho do arquivo");
    let data = std::fs::read(path).expect("ler arquivo");
    let r = faisca::frame::decode_fetch_result(data.into()).expect("decodificar");
    println!(
        "cursor={} push_server={} need_ack={} msgs={}",
        r.cursor,
        r.push_server,
        r.need_ack,
        r.messages.len()
    );
    let mut d = faisca::Decoder::new(faisca::DecoderConfig {
        emit_history: true,
        ..Default::default()
    });
    let mut out = Vec::new();
    d.process(&r, Instant::now(), &mut out);
    for e in &out {
        println!("{e:?}");
    }
    println!("{:?}", d.stats());
}
