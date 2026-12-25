-- Provision lab_worker separately with a unique secret. Connect only to an isolated pilot DB.
GRANT SELECT ON modules,release_candidates,release_inputs,module_releases,module_release_files,effective_release_rule,lab_heartbeat,lab_results TO lab_worker;
GRANT SELECT(mode,id) ON lab_default_history TO lab_worker;
GRANT INSERT ON lab_screens,lab_results,lab_heartbeat TO lab_worker;
GRANT UPDATE ON lab_heartbeat TO lab_worker;
GRANT UPDATE(content) ON release_inputs TO lab_worker;
GRANT UPDATE(state,background,claim,attempts,lease_until,report,approved_at,automatic_rule) ON release_candidates TO lab_worker;
