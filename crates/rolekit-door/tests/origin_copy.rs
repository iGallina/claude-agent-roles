//! ORG-2: spawn and delegate copy the parent origin into the child brief and each descendant row.
use rolekit_door::{delegate_row, spawn_brief, Origin, Payload};

mod origin {
    use super::*;

    fn parent() -> Origin {
        Origin::new(
            "owner",
            "2026-12-01T10:00:00Z",
            "Quero a fila de testes verde hoje.",
            "whatsapp:msg-7",
        )
        .expect("valid origin")
    }

    #[test]
    fn copied_to_child_brief_and_rows() {
        let parent = parent();

        let brief = spawn_brief(&parent, "Corrigir o teste de fila.");
        assert_eq!(brief.origin, parent);
        assert_eq!(brief.body, "Corrigir o teste de fila.");

        let row = delegate_row(&parent, Payload::new("resumo", "delegado"));
        assert_eq!(row.origin, parent);

        // A grandchild copies from the child's origin, which is still the owner's.
        let grandchild = spawn_brief(&brief.origin, "sub-tarefa");
        assert_eq!(grandchild.origin, parent);
        assert_eq!(grandchild.origin.verbatim(), parent.verbatim());
        assert_eq!(grandchild.origin.source(), "whatsapp:msg-7");
    }
}
