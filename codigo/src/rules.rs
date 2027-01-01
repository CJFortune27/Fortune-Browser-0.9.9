//! ¿Esta petición necesita una ventana emergente real (con `window.opener`)?
//! Lo demás se abre como pestaña normal.
use url::Url;

/// Proveedores de identidad y pago conocidos: (dominio, comienzo de ruta).
const PROVIDERS: &[(&str, &str)] = &[
    ("accounts.google.com", ""),
    ("accounts.youtube.com", ""),
    ("appleid.apple.com", ""),
    ("login.microsoftonline.com", ""),
    ("login.microsoft.com", ""),
    ("login.live.com", ""),
    ("accounts.spotify.com", ""),
    ("github.com", "/login"),
    ("discord.com", "/oauth2"),
    ("facebook.com", "/dialog/oauth"),
    ("facebook.com", "/login"),
    ("twitter.com", "/i/oauth2"),
    ("x.com", "/i/oauth2"),
    ("api.twitter.com", "/oauth"),
    ("linkedin.com", "/oauth"),
    ("slack.com", "/oauth"),
    ("steamcommunity.com", "/openid"),
    ("amazon.com", "/ap/"),
    ("paypal.com", ""),
];

/// Dominio registrable aproximado: basta para saber si es «el mismo sitio».
fn site(host: &str) -> String {
    let parts: Vec<&str> = host.rsplit('.').collect();
    let n = if parts.len() > 2 && parts[1].len() <= 3 && parts[0].len() == 2 {
        3
    } else {
        2
    };
    parts.into_iter().take(n).collect::<Vec<_>>().join(".")
}

pub fn is_popup(url: &str, opener: &str, sized: bool, user_initiated: bool) -> bool {
    // Las bibliotecas de acceso abren en blanco y navegan después; sin un clic es publicidad.
    if url.is_empty() || url == "about:blank" {
        return user_initiated;
    }
    let Ok(target) = Url::parse(url) else {
        return false;
    };
    if target.scheme() != "https" {
        return false;
    }
    let host = target.host_str().unwrap_or("");
    let path = target.path().to_ascii_lowercase();
    let bare = host.strip_prefix("www.").unwrap_or(host);
    if PROVIDERS
        .iter()
        .any(|(d, p)| bare == *d && path.starts_with(p))
        || [".auth0.com", ".okta.com"]
            .iter()
            .any(|d| host.ends_with(d))
        || (host.ends_with(".firebaseapp.com") && path.starts_with("/__/auth/"))
    {
        return true;
    }
    // Fuera de la lista hace falta un clic del usuario y señales de que es un acceso.
    if !user_initiated {
        return false;
    }
    let has = |name: &str| target.query_pairs().any(|(k, _)| k == name);
    if has("client_id") && (has("redirect_uri") || has("response_type")) {
        return true;
    }
    let looks = ["auth.", "login.", "sso.", "accounts.", "id."]
        .iter()
        .any(|p| host.starts_with(p))
        || ["oauth", "/auth", "signin", "sign-in", "login", "/sso"]
            .iter()
            .any(|k| path.contains(k));
    let same_site = Url::parse(opener)
        .ok()
        .and_then(|o| o.host_str().map(|h| site(h) == site(host)))
        .unwrap_or(false);
    sized && (looks || same_site)
}

#[cfg(test)]
mod tests {
    use super::is_popup;
    #[test]
    fn acceso_real_si_publicidad_no() {
        let page = "https://tienda.example.com/";
        assert!(is_popup(
            "https://accounts.google.com/o/oauth2/v2/auth?x=1",
            page,
            false,
            false
        ));
        assert!(is_popup(
            "https://www.facebook.com/dialog/oauth",
            page,
            true,
            false
        ));
        assert!(is_popup(
            "https://mi-app.firebaseapp.com/__/auth/handler",
            page,
            true,
            true
        ));
        assert!(is_popup("about:blank", page, false, true));
        assert!(is_popup(
            "https://pagos.example.com/ventana",
            page,
            true,
            true
        ));
        assert!(is_popup(
            "https://idp.otro.net/x?client_id=1&redirect_uri=y",
            page,
            false,
            true
        ));
        assert!(!is_popup("about:blank", page, true, false));
        assert!(!is_popup(
            "https://anuncios.net/promo?texto=login-oauth",
            page,
            true,
            true
        ));
        assert!(!is_popup("https://anuncios.net/login", page, true, false));
        assert!(!is_popup(
            "https://accounts.google.com.evil.net/",
            page,
            true,
            false
        ));
        assert!(!is_popup("http://accounts.google.com/", page, true, true));
        assert!(!is_popup(
            "https://noticias.net/articulo",
            page,
            false,
            true
        ));
        assert!(!is_popup(
            "https://evil.co.uk/x",
            "https://bank.co.uk/",
            true,
            true
        ));
    }
}
