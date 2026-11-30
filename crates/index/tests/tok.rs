use paperca_index::analyzer::build_analyzer;
use tantivy::tokenizer::TokenStream;

fn toks(t: &str) -> Vec<(String, usize)> {
    let mut a = build_analyzer();
    let mut s = a.token_stream(t);
    let mut v = vec![];
    while s.advance() {
        v.push((s.token().text.clone(), s.token().position));
    }
    v
}

fn texts(t: &str) -> Vec<String> {
    toks(t).into_iter().map(|x| x.0).collect()
}

#[test]
fn mixed_tokens() {
    assert_eq!(texts("Cryo-ET 亚断层平均"), ["cryo", "et", "亚断", "断层", "层平", "平均"]);
    assert_eq!(texts("Averaging Subtomograms"), ["averag", "subtomogram"]);
    assert_eq!(texts("镜"), ["镜"]);
    assert_eq!(texts("冷冻,电镜"), ["冷冻", "电镜"]);
    // consecutive positions so a phrase is a substring match
    assert_eq!(toks("冷冻电镜").iter().map(|t| t.1).collect::<Vec<_>>(), [0, 1, 2]);
}
