use faisca::normalize_unique_id as n;

#[test]
fn normaliza_usuario() {
    for input in [
        "fulano",
        "@fulano",
        "  @fulano  ",
        "https://www.tiktok.com/@fulano/live",
        "https://www.tiktok.com/@fulano/live?lang=pt-BR",
        "tiktok.com/@fulano",
        "https://m.tiktok.com/@fulano/",
    ] {
        assert_eq!(n(input).unwrap(), "fulano", "entrada: {input}");
    }
    assert_eq!(n("o.nome_com.pontos").unwrap(), "o.nome_com.pontos");
    for bad in ["", "@", "nome com espaço", "a/b", "https://www.tiktok.com/"] {
        assert!(n(bad).is_err(), "deveria recusar {bad:?}");
    }
}

#[cfg(feature = "client")]
mod client {
    use faisca::room::{parse_api_response, parse_live_html};
    use faisca::sign::{anonymous_cookie_header, parse_cookies};

    #[test]
    fn cookies() {
        let raw =
            "ttwid=1%7Cabc%7C123; Path=/; Domain=tiktok.com; Max-Age=31536000; HttpOnly; Secure";
        assert_eq!(
            parse_cookies(raw),
            vec![("ttwid".into(), "1%7Cabc%7C123".into())]
        );
        let many = "ttwid=a; Expires=Thu, 01 Jan 2030 00:00:00 GMT; Path=/, msToken=b; Path=/, sessionid=secreto";
        assert_eq!(anonymous_cookie_header(many), "ttwid=a; msToken=b");
    }

    #[test]
    fn resposta_da_api_do_tiktok() {
        let live = r#"{"statusCode":0,"data":{"user":{"roomId":"7717600404040649494","status":2},"liveRoom":{"status":2,"title":"Ao vivo"}}}"#;
        let info = parse_api_response(live).unwrap();
        assert_eq!(
            (info.room_id, info.is_live, info.title.as_str()),
            (7717600404040649494, true, "Ao vivo")
        );
        let off =
            r#"{"statusCode":0,"data":{"user":{"roomId":"1","status":4},"liveRoom":{"status":4}}}"#;
        assert!(!parse_api_response(off).unwrap().is_live);
        assert!(
            parse_api_response(r#"{"statusCode":19881007,"message":"user_not_found"}"#).is_err()
        );
        assert!(parse_api_response("não é json").is_err());
    }

    #[test]
    fn html_da_live() {
        let html = r#"<html><script id="SIGI_STATE" type="application/json">{"LiveRoom":{"liveRoomUserInfo":{"user":{"roomId":"99"},"liveRoom":{"status":2}}}}</script></html>"#;
        let info = parse_live_html(html).unwrap();
        assert_eq!((info.room_id, info.is_live), (99, true));
        assert!(parse_live_html("<html>captcha</html>").is_err());
    }
}
