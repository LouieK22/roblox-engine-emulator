//! Secret: what HttpService:GetSecret returns, a value a script can send in a request but never read. Measured on a live server,
//! engine 0.750.0.7502040 (an Open Cloud Luau Execution task, `RunService:IsStudio()` false), with three secrets of the place, of
//! the domains `example.com`, `*.example.com`, and `*`:
//!
//! - `typeof` is "Secret", `type` "userdata", and the metatable is locked. tostring (also print, `%*`, and an interpolated string)
//!   is the prefixes, `Secret(<name>)`, then the suffixes, never the value.
//! - `AddPrefix(text)` and `AddSuffix(text)` (also `addPrefix` and `addSuffix`) return a new Secret and leave the original as it was.
//!   A new prefix goes in front of the earlier ones, a new suffix after them. The text is a string, or a number written as tostring
//!   writes it (`1e-07`, `-0`, `inf`, `nan`). Anything else raises at the calling line: `invalid argument #2 (string expected, got
//!   nil)`, or `missing argument #2 (string expected)` with no text at all. A self that is no Secret raises `invalid argument #1 to
//!   'AddPrefix' (Secret expected, got string)` or `missing argument #1 to 'AddPrefix' (Secret expected)`. Arguments past the text
//!   are ignored. Each read of a method gives a new function.
//! - Any other string key, read, written, or called as a method, raises `<key> is not a valid member of Secret` without a position.
//!   A read of another type of key raises `invalid argument #2 (string expected, got number)` at the calling line.
//! - A Secret is `==` to nothing, itself included. rawequal and table keys go by identity. The VM's own errors name it
//!   (`attempt to concatenate string with Secret`).
//! - A BindableEvent or BindableFunction delivers a new Secret (not rawequal) that sends as the one fired.
//!
//! The value lives here in Rust, in no Luau value, so no script reaches it (getmetatable, debug, rawget, Context.Holders' walk).
//! Only Context.RevealSecret and the requests' checks ([`request_refusal`]) read it. The secrets Context.Secret made are kept by
//! name in the Lua state's app data ([`Named`]), where a server's GetSecret finds them ([`named`]).

use std::{collections::HashMap, rc::Rc};

use mlua::prelude::*;

use super::{
    Args, lock_metatable, raise_at_caller,
    types::{read_only_members, unknown_member},
    typeof_value, values, wrapped,
};
use crate::Engine;

#[derive(Clone)]
pub struct LSecret {
    name: Rc<[u8]>,
    value: Rc<[u8]>,
    /// Lower case: a host, `*.` and a host, or `*`
    domain: Rc<str>,
    prefix: Vec<u8>,
    suffix: Vec<u8>,
}

impl LSecret {
    fn text(&self) -> Vec<u8> {
        [&self.prefix[..], b"Secret(", &self.name, b")", &self.suffix].concat()
    }

    /// What a request sends for it
    fn revealed(&self) -> Vec<u8> {
        [&self.prefix[..], &self.value, &self.suffix].concat()
    }

    /// Whether a request may send it to `url`, as measured (the module's notes). A domain of `*` takes any URL. Otherwise the host is
    /// the URL's text after its first `://` (or all of it) up to the first `/`, less a `:` and the digits of a port, in any case.
    /// `example.com` takes that host and `www.example.com` only. `*.example.com` takes `example.com` and any host that ends in
    /// `.example.com` (`a.b.example.com`, `user@www.example.com`, and `evil.test?.example.com`, `evil.test#.example.com` and
    /// `evil.test\.example.com`, whose host a URL parser reads as `evil.test`: Roblox's check takes them too, and its request then
    /// fails `HttpError: InvalidUrl`). A port that is not digits (`example.com:`, `example.com:443:1`) matches nothing, nor does a
    /// host with a query or a fragment right after it (`example.com?x=1`) or a trailing dot.
    fn allows(&self, url: &[u8]) -> bool {
        if &*self.domain == "*" {
            return true;
        }
        let rest = url.windows(3).position(|three| three == b"://").map_or(url, |at| &url[at + 3..]);
        let authority = rest.split(|&byte| byte == b'/').next().unwrap_or_default();
        let host = match authority.iter().position(|&byte| byte == b':') {
            Some(at) => {
                let port = &authority[at + 1..];
                if port.is_empty() || !port.iter().all(u8::is_ascii_digit) {
                    return false;
                }
                &authority[..at]
            }
            None => authority,
        };
        let host = host.to_ascii_lowercase();
        match self.domain.strip_prefix("*.") {
            Some(base) => host == base.as_bytes() || (host.ends_with(base.as_bytes()) && host[..host.len() - base.len()].ends_with(b".")),
            None => host == self.domain.as_bytes() || host.strip_prefix(b"www.") == Some(self.domain.as_bytes()),
        }
    }
}

fn of(value: &LuaValue) -> Option<LSecret> {
    match value {
        LuaValue::UserData(ud) => ud.borrow::<LSecret>().ok().map(|secret| secret.clone()),
        _ => None,
    }
}

fn value(lua: &Lua, secret: LSecret) -> LuaResult<LuaValue> {
    Ok(LuaValue::UserData(lua.create_any_userdata(secret)?))
}

/// A new Secret that sends as `held` does, if `held` is one: what a bindable delivers (lua/bindable.rs)
pub fn copy(lua: &Lua, held: &LuaValue) -> LuaResult<Option<LuaValue>> {
    of(held).map(|secret| value(lua, secret)).transpose()
}

/// The error a request raises for the Secrets it holds (`url` when it is one, the values of `headers`, `body` when it is one), or
/// None, in a live server's order: a missing `url` (`Invalid request options, Url is empty`), one that is no string or Secret,
/// a Secret `body`, then a host a Secret's domain does not take. A request that holds no Secret is not looked at.
pub fn request_refusal(url: &LuaValue, headers: &LuaValue, body: &LuaValue) -> LuaResult<Option<&'static str>> {
    let mut held: Vec<LSecret> = of(url).into_iter().chain(of(body)).collect();
    if let LuaValue::Table(headers) = headers {
        for pair in headers.pairs::<LuaValue, LuaValue>() {
            held.extend(of(&pair?.1));
        }
    }
    if held.is_empty() {
        return Ok(None);
    }
    let url = match url {
        LuaValue::String(text) => text.as_bytes().to_vec(),
        LuaValue::Nil => return Ok(Some("Invalid request options, Url is empty")),
        other => match of(other) {
            Some(secret) => secret.revealed(),
            None => return Ok(Some("Invalid URL type, URL should be a string or secret.")),
        },
    };
    if of(body).is_some() {
        return Ok(Some("Invalid request options, Body should be a string"));
    }
    Ok((!held.iter().all(|secret| secret.allows(&url))).then_some("This secret cannot be used for a specified domain"))
}

/// The secrets Context.Secret made, by name, the last of a name replacing the one before
#[derive(Default)]
struct Named(HashMap<Rc<[u8]>, LSecret>);

/// HttpService:GetSecret(name) on a server: a new Secret of the secret Context.Secret last made with that name, or nil
pub fn named(lua: &Lua, name: &LuaValue) -> LuaResult<LuaValue> {
    let LuaValue::String(name) = name else { return Ok(LuaValue::Nil) };
    let found = lua.app_data_ref::<Named>().and_then(|named| named.0.get(&*name.as_bytes()).cloned());
    found.map_or(Ok(LuaValue::Nil), |secret| value(lua, secret))
}

/// Context.Secret(name, value, domain): the Secret HttpService:GetSecret would return for a secret of that name, value and domain,
/// and the secret a server's GetSecret(name) finds from then on. The domain is required: a host, `*.` and a host, or `*` for any (an
/// empty one, which Roblox's secrets settings refuse, raises).
pub fn make_function(lua: &Lua) -> LuaResult<LuaFunction> {
    super::lua_fn(lua, |lua, (name, secret, domain): (LuaValue, LuaValue, LuaValue)| {
        let text = |value: &LuaValue| match value {
            LuaValue::String(text) => Some(text.as_bytes().to_vec()),
            _ => None,
        };
        let Some(name) = text(&name) else { return Err(LuaError::runtime("Context.Secret: a name (a string) expected")) };
        let Some(secret) = text(&secret) else { return Err(LuaError::runtime("Context.Secret: a value (a string) expected")) };
        let Some(domain) = text(&domain).filter(|domain| !domain.is_empty()) else {
            return Err(LuaError::runtime("Context.Secret: a domain (a host, *.host or *) expected"));
        };
        let domain = String::from_utf8_lossy(&domain).to_ascii_lowercase();
        let made = LSecret { name: name.into(), value: secret.into(), domain: domain.into(), prefix: Vec::new(), suffix: Vec::new() };
        if lua.app_data_ref::<Named>().is_none() {
            lua.set_app_data(Named::default());
        }
        lua.app_data_mut::<Named>().expect("named secrets").0.insert(made.name.clone(), made.clone());
        value(lua, made)
    })
}

/// Context.RevealSecret(secret): what a request sends for it, the prefixes, the value and the suffixes
pub fn reveal_function(lua: &Lua, engine: &Rc<Engine>) -> LuaResult<LuaFunction> {
    let e = engine.clone();
    super::lua_fn(lua, move |lua, secret: LuaValue| match of(&secret) {
        Some(secret) => lua.create_string(secret.revealed()),
        None => Err(LuaError::runtime(format!("Context.RevealSecret: a Secret expected, got {}", typeof_value(&e, &secret)))),
    })
}

#[inline(never)]
pub fn register(lua: &Lua, engine: &Rc<Engine>) -> LuaResult<()> {
    let affix = |name: &'static str, front: bool| {
        let e = engine.clone();
        super::create_boxed_fn(lua, Box::new(move |lua, args: LuaMultiValue| {
            let args = Args::new(args);
            let outcome = (|| {
                let Some(mut secret) = of(args.get(0)) else {
                    if args.is_empty() {
                        return raise_at_caller(format!("missing argument #1 to '{name}' (Secret expected)"));
                    }
                    return raise_at_caller(format!("invalid argument #1 to '{name}' (Secret expected, got {})", typeof_value(&e, args.get(0))));
                };
                let text = match args.get(1) {
                    LuaValue::String(text) => text.as_bytes().to_vec(),
                    number @ (LuaValue::Number(_) | LuaValue::Integer(_)) => lua.coerce_string(number.clone())?.map(|text| text.as_bytes().to_vec()).unwrap_or_default(),
                    _ if args.len() < 2 => return raise_at_caller("missing argument #2 (string expected)"),
                    other => return raise_at_caller(format!("invalid argument #2 (string expected, got {})", typeof_value(&e, other))),
                };
                if front {
                    secret.prefix.splice(0..0, text);
                } else {
                    secret.suffix.extend(text);
                }
                Ok(values([value(lua, secret)?]))
            })();
            super::encode(lua, outcome)
        }))
    };
    let (add_prefix, add_suffix) = (affix("AddPrefix", true)?, affix("AddSuffix", false)?);
    let e = engine.clone();
    let (dotted_prefix, dotted_suffix) = (add_prefix.clone(), add_suffix.clone());
    let index = wrapped(lua, engine, "__index", move |lua, args| {
        let args = Args::new(args);
        if let LuaValue::String(key) = args.get(1) {
            let (name, method) = match &*key.as_bytes() {
                b"AddPrefix" | b"addPrefix" => ("AddPrefix", &dotted_prefix),
                b"AddSuffix" | b"addSuffix" => ("AddSuffix", &dotted_suffix),
                _ => return unknown_member(&e, args.get(1), "Secret", false),
            };
            return Ok(values([LuaValue::Function(super::cfunction::over_rust(lua, name, super::cfunction::Kind::Served, method.clone())?)]));
        }
        unknown_member(&e, args.get(1), "Secret", false)
    })?;
    let newindex = read_only_members(lua, engine, "Secret", &[])?;
    let text = super::create_boxed_val(lua, Box::new(|lua, this| Ok(LuaValue::String(lua.create_string(of(&this).map(|secret| secret.text()).unwrap_or_default())?))))?;
    let eq = super::create_boxed_val2(lua, Box::new(|_, _, _| Ok(LuaValue::Boolean(false))))?;
    lua.register_userdata_type::<LSecret>(|registry| {
        registry.add_meta_field("__type", "Secret");
        registry.add_meta_field("__index", index);
        registry.add_meta_field("__newindex", newindex);
        registry.add_meta_field("__tostring", text);
        registry.add_meta_field("__eq", eq);
    })?;
    let sample = lua.create_any_userdata(LSecret { name: Rc::from(&b""[..]), value: Rc::from(&b""[..]), domain: Rc::from("*"), prefix: Vec::new(), suffix: Vec::new() })?;
    lock_metatable(lua, &sample)?;
    let calls = lua.create_table()?;
    calls.raw_set("AddPrefix", add_prefix.clone())?;
    calls.raw_set("addPrefix", add_prefix)?;
    calls.raw_set("AddSuffix", add_suffix.clone())?;
    calls.raw_set("addSuffix", add_suffix)?;
    super::raw::set_table_namecall(lua, &sample, calls, "Secret", lua.create_table()?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The hosts each domain took and refused on the live server, 0.750.0.7502040 (the module's notes). `*.example.com` took the
    /// URLs a URL parser reads as `evil.test`, and the request then failed `HttpError: InvalidUrl`.
    #[test]
    fn domains_match_hosts_as_a_server_matches_them() {
        let secret = |domain: &str| LSecret { name: Rc::from(&b"n"[..]), value: Rc::from(&b"v"[..]), domain: Rc::from(domain), prefix: Vec::new(), suffix: Vec::new() };
        let (exact, wild, any) = (secret("example.com"), secret("*.example.com"), secret("*"));
        for url in ["https://example.com/", "https://EXAMPLE.COM/", "HTTPS://EXAMPLE.COM/", "https://example.com", "https://example.com:443/", "https://example.com:0443/", "https://example.com:99999/", "http://example.com/", "https://www.example.com/", "https://WWW.example.com/", "https://www.example.com:443/", "example.com/", "ftp://example.com/"] {
            assert!(exact.allows(url.as_bytes()), "{url}");
        }
        for url in ["https://example.org/", "https://example.com./", "https://user@example.com/", "https://user@www.example.com/", "https://a.b.example.com/", "https://foo.example.com/", "https://www.www.example.com/", "https://www2.example.com/", "https://example.com?x=1", "https://example.com#x", "https://example.com:/", "https://example.com:44x/", "https://example.com:443:1/", "https:/example.com/", "a://b://example.com/", "//example.com/", "https://example.org\\@example.com/", "https://example.com:443@example.org/", "https://www.example.com.example.org/", "not a url", "", "https://evil.test?.example.com/", "https://evil.test#.example.com/", "https://evil.test\\.example.com/", "https://example.com@evil.test/", "https://evil.test@example.com/"] {
            assert!(!exact.allows(url.as_bytes()), "{url}");
        }
        for url in ["https://example.com/", "https://www.example.com/", "https://WWW.EXAMPLE.COM/", "https://a.b.example.com/", "https://foo.example.com/", "https://user@www.example.com/", "https://www.example.com:443/", "https://example.com:443/", "https://evil.test?.example.com/", "https://evil.test?.example.com", "https://evil.test#.example.com/", "https://evil.test\\.example.com/", "https://evil.test@www.example.com/"] {
            assert!(wild.allows(url.as_bytes()), "{url}");
        }
        for url in ["https://example.org/", "https://www.example.org/", "https://example.com./", "https://user@example.com/", "https://x.example.com?q", "https://example.com:x/", "https://www.example.com:/", "https://example.com@evil.test/", "https://evil.test@example.com/"] {
            assert!(!wild.allows(url.as_bytes()), "{url}");
        }
        for url in ["https://example.org/", "http://example.net/", "not a url", ""] {
            assert!(any.allows(url.as_bytes()), "{url}");
        }
    }
}
