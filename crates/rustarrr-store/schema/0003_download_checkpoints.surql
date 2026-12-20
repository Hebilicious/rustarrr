DEFINE FIELD IF NOT EXISTS external_id ON TABLE download TYPE option<string>;
DEFINE FIELD IF NOT EXISTS orchestrator_state ON TABLE download TYPE option<string>;
DEFINE FIELD IF NOT EXISTS failure_cause ON TABLE download TYPE option<object> FLEXIBLE;
DEFINE FIELD IF NOT EXISTS request ON TABLE download TYPE option<object> FLEXIBLE;
DEFINE FIELD IF NOT EXISTS rerouted_from ON TABLE download TYPE option<string>;
