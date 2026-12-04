//! Comparing text the way people search: without accents or capitals, every word somewhere.

/// Without accents or capitals, so "pedido" finds "Pedidos" and "region" finds "región".
pub fn fold(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            'á' | 'à' | 'ä' | 'â' | 'Á' | 'À' | 'Ä' | 'Â' => 'a',
            'é' | 'è' | 'ë' | 'ê' | 'É' | 'È' | 'Ë' | 'Ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' | 'Í' | 'Ì' | 'Ï' | 'Î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' | 'Ó' | 'Ò' | 'Ö' | 'Ô' => 'o',
            'ú' | 'ù' | 'ü' | 'û' | 'Ú' | 'Ù' | 'Ü' | 'Û' => 'u',
            'ñ' | 'Ñ' => 'n',
            c => c.to_ascii_lowercase(),
        })
        .collect()
}

/// Every word of the query is in the text.
pub fn matches(text: &str, query: &str) -> bool {
    let t = fold(text);
    fold(query).split_whitespace().all(|w| t.contains(w))
}

#[cfg(test)]
mod tests {
    #[test]
    fn accents_capitals_and_words() {
        assert!(super::matches("Región Metropolitana", "region METRO"));
        assert!(!super::matches("Región", "norte"));
    }
}
