-- Lane 7 council fixes. F-100 (DSK-3): one open desk item for each dedupe key, as a unique
-- constraint. `state` holds the Rust variant name. F-06 b (STO-2): no desk table takes an empty
-- scope; SQLite cannot add a CHECK to a table, so each table gets two triggers.
CREATE UNIQUE INDEX IF NOT EXISTS desk_items_open_dedupe ON desk_items (dedupe_key)
    WHERE state IN ('Admitted', 'AdvisorReview', 'OwnerQueue', 'Decided', 'AwaitingReceipt');
CREATE TRIGGER IF NOT EXISTS desk_items_scope_ins BEFORE INSERT ON desk_items WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_items_scope_upd BEFORE UPDATE OF scope ON desk_items WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_marks_scope_ins BEFORE INSERT ON desk_marks WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_marks_scope_upd BEFORE UPDATE OF scope ON desk_marks WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_execution_source_scope_ins BEFORE INSERT ON desk_execution_source WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_execution_source_scope_upd BEFORE UPDATE OF scope ON desk_execution_source WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_execution_scope_ins BEFORE INSERT ON desk_execution WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_execution_scope_upd BEFORE UPDATE OF scope ON desk_execution WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_dependency_scope_ins BEFORE INSERT ON desk_dependency WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_dependency_scope_upd BEFORE UPDATE OF scope ON desk_dependency WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_recovery_scope_ins BEFORE INSERT ON desk_recovery WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_recovery_scope_upd BEFORE UPDATE OF scope ON desk_recovery WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_chat_waiter_scope_ins BEFORE INSERT ON desk_chat_waiter WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_chat_waiter_scope_upd BEFORE UPDATE OF scope ON desk_chat_waiter WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_chat_answer_scope_ins BEFORE INSERT ON desk_chat_answer WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_chat_answer_scope_upd BEFORE UPDATE OF scope ON desk_chat_answer WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_chat_inbox_scope_ins BEFORE INSERT ON desk_chat_inbox WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_chat_inbox_scope_upd BEFORE UPDATE OF scope ON desk_chat_inbox WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_audit_event_scope_ins BEFORE INSERT ON desk_audit_event WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_audit_event_scope_upd BEFORE UPDATE OF scope ON desk_audit_event WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_audit_week_scope_ins BEFORE INSERT ON desk_audit_week WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_audit_week_scope_upd BEFORE UPDATE OF scope ON desk_audit_week WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_audit_sample_scope_ins BEFORE INSERT ON desk_audit_sample WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_audit_sample_scope_upd BEFORE UPDATE OF scope ON desk_audit_sample WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_audit_alarm_scope_ins BEFORE INSERT ON desk_audit_alarm WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_audit_alarm_scope_upd BEFORE UPDATE OF scope ON desk_audit_alarm WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_view_row_scope_ins BEFORE INSERT ON desk_view_row WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_view_row_scope_upd BEFORE UPDATE OF scope ON desk_view_row WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_advisor_slice_scope_ins BEFORE INSERT ON desk_advisor_slice WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_advisor_slice_scope_upd BEFORE UPDATE OF scope ON desk_advisor_slice WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_advisor_observation_scope_ins BEFORE INSERT ON desk_advisor_observation WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_advisor_observation_scope_upd BEFORE UPDATE OF scope ON desk_advisor_observation WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_shadow_list_scope_ins BEFORE INSERT ON desk_shadow_list WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_shadow_list_scope_upd BEFORE UPDATE OF scope ON desk_shadow_list WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_view_batch_scope_ins BEFORE INSERT ON desk_view_batch WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_view_batch_scope_upd BEFORE UPDATE OF scope ON desk_view_batch WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_jobs_scope_ins BEFORE INSERT ON desk_jobs WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
CREATE TRIGGER IF NOT EXISTS desk_jobs_scope_upd BEFORE UPDATE OF scope ON desk_jobs WHEN NEW.scope = ''
BEGIN SELECT RAISE(ABORT, 'STO-2: empty scope'); END;
