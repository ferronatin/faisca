//! Gera os tokens de uma requisição de exemplo, sem tocar na rede.
//!
//! ```bash
//! cargo run --release --example assinatura --features native
//! ```

use faisca::{x_bogus, x_gnarly, XBogusConfig, XGnarlyConfig};

fn main() {
    let ua = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
              (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
    let query = "aid=1988&app_name=tiktok_web&device_platform=web&room_id=7351234567890123456";

    println!("query:    {query}");
    println!("X-Bogus:  {}", x_bogus(query, ua, &XBogusConfig::default()));
    println!(
        "X-Gnarly: {}",
        x_gnarly(query, "", ua, &XGnarlyConfig::default())
    );
}
