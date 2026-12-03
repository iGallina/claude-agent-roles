//! ORG-6: a model summary lives in the payload, apart from `origin.verbatim`.
use rolekit_door::{Origin, Payload};

mod origin {
    use super::*;

    #[test]
    fn summary_stays_in_payload() {
        let verbatim = "Aprovo a mudança, sem deploy.";
        let origin = Origin::new("owner", "2026-12-01T10:00:00Z", verbatim, "whatsapp:msg-9")
            .expect("valid origin");

        let payload = Payload::new("Resumo do modelo: pedir deploy", "Corpo da proposta.");

        assert_eq!(origin.verbatim(), verbatim);
        assert!(!origin.verbatim().contains("Resumo do modelo"));
        assert_eq!(payload.summary(), "Resumo do modelo: pedir deploy");
        assert_eq!(payload.body(), "Corpo da proposta.");
    }
}
