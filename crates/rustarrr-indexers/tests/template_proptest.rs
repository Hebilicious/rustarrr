use proptest::prelude::*;
use rustarrr_indexers::cardigann::template::{TemplateContext, render_template};

proptest! {
    #[test]
    fn malformed_templates_never_hang_or_panic(
        input in "[a-zA-Z0-9 ._{}()\"'|\\-\\\\]{0,120}",
    ) {
        let ctx = TemplateContext {
            keywords: "test".to_owned(),
            raw_keywords: "test".to_owned(),
            categories: vec!["2000".to_owned(), "5000".to_owned()],
            ..Default::default()
        };
        let _ = render_template(&input, &ctx);
    }
}

#[test]
fn adversarial_malformed_templates_terminate_cleanly() {
    let ctx = TemplateContext {
        keywords: "dune".to_owned(),
        ..Default::default()
    };
    let cases = [
        ")))))",
        "{{ ) }}",
        "{{ ))))) }}",
        "{{ ( }}",
        "{{ (((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((( }}",
        "{{ \"unclosed }}",
        "{{ 'unclosed }}",
        "{{ if .Keywords }}no end",
        "{{ else }}{{ end }}",
        "{{ range .Categories }}unclosed",
        "{{ or ) ( .Keywords }}",
        "{{ | | ) ( \" }}",
    ];
    for case in cases {
        let _ = render_template(case, &ctx);
    }
}
