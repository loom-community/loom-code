use loom_code_core::checkpoint::CheckpointThreshold;
use loom_code_core::loop_state::CheckpointConfig;

#[test]
fn default_checkpoint_threshold_is_eighty_percent() {
    let config = CheckpointConfig::default();
    assert_eq!(config.threshold.budget_percent, 80);
    assert!(config.due(0, 0, 0, 80));
    assert!(!config.due(0, 0, 0, 79));
}

#[test]
fn custom_checkpoint_threshold_is_testable() {
    let config = CheckpointConfig {
        threshold: CheckpointThreshold {
            event_interval: 2,
            ..Default::default()
        },
        ..Default::default()
    };
    assert!(!config.due(1, 0, 0, 0));
    assert!(config.due(2, 0, 0, 0));
}
