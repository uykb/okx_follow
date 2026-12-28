use std::collections::HashMap;

const BINANCE_1000X_BASES: &[&str] = &[
    "PEPE", "SHIB", "BONK", "FLOKI", "LUNC", "XEC", "SATS", "RATS", "CAT", "CHEEMS", "WHY", "MOG",
    "TOSHI",
];

fn strip_1000x_or_k(base: &str) -> (&str, bool) {
    if let Some(tail) = base.strip_prefix("1000") {
        if BINANCE_1000X_BASES.contains(&tail) {
            return (tail, true);
        }
    }
    if let Some(tail) = base.strip_prefix('K') {
        if BINANCE_1000X_BASES.contains(&tail) {
            return (tail, true);
        }
    }
    if BINANCE_1000X_BASES.contains(&base) {
        return (base, true);
    }
    (base, false)
}

pub fn parse_canonical_pair(raw: &str) -> (String, String) {
    let mut s = raw.trim().to_uppercase();
    for suffix in [".P", ":USDT", ":USDC", ":USD", "-SWAP", "_SWAP", "-PERP", "_PERP"] {
        if let Some(stripped) = s.strip_suffix(suffix) {
            if !stripped.is_empty() {
                s = stripped.to_string();
            }
        }
    }
    if let Some(stripped) = s.strip_suffix("PERP") {
        if !stripped.is_empty() {
            s = stripped.to_string();
        }
    }

    let normalized = s.replace('/', "-");
    let parts: Vec<&str> = normalized.split('-').filter(|p| !p.is_empty()).collect();
    if parts.len() == 2 {
        let base = parts[0].to_string();
        let quote = if parts[1] == "USDC" {
            "USDC"
        } else {
            "USDT"
        };
        return (base, quote.to_string());
    }

    let compact = normalized.replace('-', "");
    for quote in ["USDT", "USDC", "USD"] {
        if let Some(base) = compact.strip_suffix(quote) {
            if !base.is_empty() {
                let out_quote = if quote == "USDC" { "USDC" } else { "USDT" };
                return (base.to_string(), out_quote.to_string());
            }
        }
    }
    (compact, "USDT".to_string())
}

pub fn to_binance_futures_symbol(raw: &str, aliases: &HashMap<String, String>) -> String {
    let clean = raw.trim().to_uppercase();
    if let Some(mapped) = aliases.get(&clean) {
        return mapped.to_uppercase();
    }
    if let Some(stripped) = clean.strip_suffix("-SWAP") {
        if let Some(mapped) = aliases.get(stripped) {
            return mapped.to_uppercase();
        }
    }
    let (base, quote) = parse_canonical_pair(raw);
    if let Some(mapped) = aliases.get(&base) {
        return mapped.to_uppercase();
    }
    let (root, is_1000x) = strip_1000x_or_k(&base);
    let bn_base = if is_1000x {
        format!("1000{root}")
    } else {
        base
    };
    let out_quote = if quote == "USDC" { "USDC" } else { "USDT" };
    format!("{bn_base}{out_quote}")
}

pub fn to_okx_swap_inst(raw: &str) -> String {
    let (base, quote) = parse_canonical_pair(raw);
    let (root, is_1000x) = strip_1000x_or_k(&base);
    let okx_base = if is_1000x { root } else { &base };
    let okx_quote = if quote == "USDC" { "USDC" } else { "USDT" };
    format!("{okx_base}-{okx_quote}-SWAP")
}

pub fn to_hyperliquid_coin(raw: &str) -> String {
    let (base, _) = parse_canonical_pair(raw);
    let (root, is_1000x) = strip_1000x_or_k(&base);
    if is_1000x && matches!(root, "PEPE" | "SHIB" | "BONK" | "FLOKI" | "LUNC") {
        return format!("k{root}");
    }
    base
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_1000x_and_k_prefix_roundtrip() {
        let aliases = HashMap::new();
        for inp in ["PEPE-USDT-SWAP", "kPEPE", "1000PEPEUSDT", "PEPEUSDT"] {
            assert_eq!(to_binance_futures_symbol(inp, &aliases), "1000PEPEUSDT");
            assert_eq!(to_okx_swap_inst(inp), "PEPE-USDT-SWAP");
            assert_eq!(to_hyperliquid_coin(inp), "kPEPE");
        }
    }

    #[test]
    fn test_webhook_and_tradfi_variants() {
        let mut aliases = HashMap::new();
        aliases.insert("ANTHROPIC".to_string(), "ANTUSDT".to_string());

        assert_eq!(to_okx_swap_inst("BTC-PERP"), "BTC-USDT-SWAP");
        assert_eq!(to_okx_swap_inst("BTCUSDC"), "BTC-USDC-SWAP");
        assert_eq!(to_okx_swap_inst("SOL/USDT:USDT"), "SOL-USDT-SWAP");
        assert_eq!(to_okx_swap_inst("XAUUSD"), "XAU-USDT-SWAP");
        assert_eq!(to_binance_futures_symbol("ANTHROPIC-USDT-SWAP", &aliases), "ANTUSDT");
        assert_eq!(to_binance_futures_symbol("BTCUSDC", &aliases), "BTCUSDC");
    }
}
