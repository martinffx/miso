# Runtime test ledger

Each Runtime test (`src/ui/realm/run/tests/`) moved intact from the old Model harness is decided here: DELETE (a lower-layer test already asserts the rule), PORT (the rule was not covered below; moved to the owner, then the Runtime copy deleted) or KEEP (genuine cross-component wiring). Only the KEEP rows are listed below; the deleted and ported ones are counted under Totals.

## Totals

Unique Runtime tests (`src/ui/realm/run/tests/`) before and after the three groups. Method: counted one row per original test from the per-test verdicts, checked against the 436 `#[test]` functions in `cedc251:src/ui/realm/run/tests/` (the only difference was the split test below).

| group | before | after (kept) | deleted | ported |
|---|---|---|---|---|
| 1 | 112 | 10 | 77 | 25 |
| 2 | 143 | 56 | 60 | 27 |
| 3 | 181 | 111 | 51 | 19 |
| **total** | 436 | 177 | 188 | 71 |

436 Runtime tests became 177 (59% fewer). `the_layout_sizes_the_prompt_from_the_rows_the_prompt_wants` was split into two kept tests during the pruning; it is listed once, under its old name. The 71 ported Runtime tests became fewer new lower-layer tests (several share one), so the rules the deleted and ported tests asserted are now pinned at the store, component, step or view that owns them. The 177 that remain assert cross-component wiring, frame-step ordering and terminal, scrollback or viewport behaviour.

## Kept Runtime tests

| file | test | reason |
|---|---|---|
| command_picker.rs | `a_modal_hides_the_composer_and_returns_the_draft_untouched_on_close` | Runtime wiring: a Modal in the Picker hides the Composer draw and takes its keys; the draft survives close |
| command_picker.rs | `every_modal_is_titled_and_hides_the_composer` | Runtime wiring: each Modal kind hides the Composer and Esc brings it back |
| composer_history.rs | `history_intents_are_ignored_while_the_composer_is_not_free` | Runtime wiring: a Question Prompt holds the keys, so history keys do not reach the Composer (the awaiting half is also at `realm/components/composer/tests/history_intents.rs::history_is_not_recalled_by_a_locked_composer`) |
| composer_history.rs | `history_intents_are_ignored_while_an_approval_is_active` | Runtime wiring: an approval on screen holds Up/Down; the Composer is not recalled |
| model_theme_picker.rs | `theme_selection_updates_live_component_styles` | Runtime wiring: a theme pick restyles the mounted Composer, Status Bar and Mode Line |
| model_theme_picker.rs | `a_modal_picker_takes_focus_from_the_screen_and_gives_it_back_on_close` | Runtime wiring: Screen focus moves to the Picker for a Modal and back to the Composer on close |
| model_theme_picker.rs | `the_down_key_on_an_empty_draft_opens_the_agents_picker_over_real_children` | Runtime wiring: Down in the Composer opens the Picker over the Agent Store's children |
| file_reference.rs | `selecting_file_reference_replaces_active_token_without_submitting` | Runtime wiring: a Picker selection writes the Composer Store and the Composer takes the keyboard back with its blink restarted (the draft, cursor and no-submit halves are at `realm/components/picker/tests/files.rs::enter_replaces_the_token_up_to_the_cursor_with_the_reference_and_closes`) |
| file_reference.rs | `picker_state_changes_do_not_affect_projection_state` | Runtime wiring: opening and closing the Picker leaves the Stream Section's committed lines and live text alone |
| builtin_commands.rs | `builtin_submissions_open_pickers_only_after_the_agent_accepts` | Runtime wiring: a typed built-in is awaited, then the accepted outcome opens the panel in the Picker and clears the draft |
| permissions_panel.rs | `a_question_over_an_open_permissions_panel_is_one_screen` | Asserts the Question has focus (`Id::Question`) and both draw; the Screen rule is `store/screen.rs::a_question_over_an_open_permissions_panel_is_one_screen` |
| permissions_panel.rs | `config_opens_the_config_prompt_in_the_band` | Runtime wiring: `/config` outcome to Config Prompt focus and draw |
| permissions_panel.rs | `a_question_pre_empts_the_config_prompt_and_it_returns_with_its_state` | Focus handed between two prompts, Config state kept |
| permissions_panel.rs | `an_approval_arriving_while_config_is_open_takes_the_band_and_config_returns_after_it` | Focus handed between two prompts; `store/screen.rs::the_shown_prompt_is_what_waits_then_config` covers only the table |
| permissions_panel.rs | `escape_on_the_config_form_closes_the_prompt` | Focus returns to the Composer after the Config Prompt closes |
| permissions_panel.rs | `keys_batched_behind_a_closing_permissions_key_follow_it_into_the_composer` | Event batching across two components |
| permissions_panel.rs | `a_permissions_key_that_sends_no_message_still_shows_on_screen` | A key that sends no message still redraws: frame wiring |
| permissions_panel.rs | `an_esc_after_the_permissions_panel_closed_reaches_the_composer` | Key routing after the panel closes |
| permissions_panel.rs | `the_selected_permission_row_stays_visible_after_a_resize` | Terminal height reaches the panel through the layout |
| permissions_panel.rs | `a_redraw_does_not_reset_the_permissions_scroll` | Scroll state across frames at the layout height |
| permissions_panel.rs | `a_prompt_arriving_mid_draft_takes_the_keys_and_sends_no_composer_text` | Keyboard handed from the Composer to a prompt |
| permissions_panel.rs | `permissions_command_opens_the_panel_with_startup_sources` | Startup sources reach the panel through `/permissions` |
| permissions_panel.rs | `panel_refreshes_on_root_snapshot` | Root publish reaches the panel; a child publish does not |
| permissions_panel.rs | `escape_closes_the_panel_and_returns_focus_to_the_composer` | Focus returns to the Composer; the panel stays mounted |
| permissions_panel.rs | `an_approval_shows_over_the_permissions_panel_and_takes_its_keyboard` | Prompt over a base page and back |
| permissions_panel.rs | `a_prompt_arriving_mid_rule_entry_takes_the_keys_and_the_entry_survives` | Prompt takes the keys mid-entry; the panel keeps its state |
| permissions_panel.rs | `a_key_typed_through_over_the_permissions_page_is_dropped_not_given_to_the_rules` | Key routing between a prompt and the page under it |
| permissions_panel.rs | `a_prompt_arriving_while_the_composer_is_idle_takes_the_keyboard_and_gives_it_back` | Focus handed to a prompt and back |
| permissions_panel.rs | `permissions_panel_is_available_while_streaming` | `/permissions` through the submission round trip while a turn streams |
| prompt_panel.rs | `a_command_that_does_not_fit_cannot_be_approved_without_scrolling_to_it` | The layout height decides what the prompt shows and so whether it arms |
| prompt_panel.rs | `a_call_waiting_behind_an_open_picker_does_not_take_its_keys` | Key routing between a picker and a waiting prompt |
| prompt_panel.rs | `a_question_arriving_over_an_open_picker_closes_it_and_takes_the_keys` | Focus and keys move from the Picker to the Question |
| prompt_panel.rs | `an_approval_arriving_over_the_command_picker_puts_the_users_draft_back` | Step closes the Picker component, which gives the draft back to the Composer |
| prompt_panel.rs | `a_small_terminal_gives_the_prompt_the_whole_frame_and_the_draft_returns_after_it` | Composer hidden by the layout and drawn again after the prompt |
| prompt_panel.rs | `a_squeezed_question_fills_the_frame` | Runtime wiring: the decision is `store/screen.rs::a_prompt_over_the_root_fills_a_squeezed_frame`, but only the App view's `prompt_fills_frame` branch (`realm/app.rs`) draws the prompt alone with no Status Bar or Mode Line; no lower layer draws the App view. Restored from cedc251; also asserts the prompt is drawn once, so skipping the early return fails it |
| prompt_panel.rs | `a_picker_opened_by_a_message_queued_behind_the_prompt_does_not_appear_under_it` | Frame-step ordering: a queued picker request versus a prompt |
| prompt_panel.rs | `the_first_frame_after_a_prompt_arrives_reserves_and_draws_no_picker_before_the_picker_ticks` | Frame-step ordering between the prompt arrival and the Picker's tick |
| prompt_rejection.rs | `a_prompt_replaces_the_composer_and_the_draft_returns_after_it` | Composer hidden by the prompt, status bar follows, draft returns |
| prompt_rejection.rs | `a_prompt_over_the_inspector_is_visible_and_answerable` | A prompt over the Inspector takes the keys and answers |
| approval_queue.rs | `attributed_approvals_queue_route_and_restore_focus` | Queue order, routed commands and focus across a child approval and Ctrl-C |
| approval_queue.rs | `the_poll_takes_one_event_per_tick_whether_or_not_a_prompt_is_on_screen` | Asserts the Runtime's poll strategy |
| approval_queue.rs | `an_inspector_whose_child_is_gone_derives_to_the_root` | Focus returns to the Composer and the Inspector stops drawing; the Screen rule is `store/screen.rs::an_inspector_whose_child_is_not_listed_is_the_root` |
| question_panel.rs | `root_question_is_visible_during_child_inspection_and_restores_focus` | Question over the Inspector, focus back to it |
| question_panel.rs | `a_question_over_a_draft_takes_the_keyboard_and_gives_it_back` | Question over a draft and the full checklist; approvals ahead of it; focus back |
| question_panel.rs | `question_focus_survives_delayed_composer_acknowledgment` | Focus after a late submission acceptance |
| question_panel.rs | `question_disconnect_keeps_the_question_without_success_or_quit` | end-to-end disconnect → decline → Ctrl-C exit; lower halves: `realm/components/question_prompt/tests.rs::a_decline_that_cannot_reach_the_agent_hides_the_question_and_shows_the_error_summary`; `escape_leaves_the_note_editor_before_it_interrupts` (prompt tests); `realm/interrupt/tests.rs::a_question_declined_after_the_agent_is_gone_stays_hidden_and_ctrl_c_reaches_exit`; `realm/steps/apply_tests.rs::the_agent_going_away_quits_on_an_empty_draft_or_a_quit_and_shows_the_error_on_any_other` |
| question_panel.rs | `session_render_cache_survives_height_only_changes_and_updates_on_new_content` | The Runtime feeds width, theme, phase and the clock to the Stream Section; the rule itself is `views/stream_section.rs::sync_replans_only_when_width_theme_tick_or_session_change` |
| question_panel.rs | `question_panel_stays_shown_during_resizing_and_updates` | Layout and resize with a question on screen and snapshots arriving |
| shell_approval.rs | `shell_approval_replaces_composer_and_sends_only_approval_commands` | Composer Enter while an approval has the keys; only approval commands reach the Agent |
| interrupt_hold.rs | `the_git_probe_is_requested_once_when_work_ends_even_after_an_interrupt` | The frame's git step reads the interrupt hold and the Session; a real probe worker |
| interrupt_hold.rs | `a_steering_reply_ending_after_the_hold_releases_probes_git_again` | The frame's git step reads the interrupt hold and the Session; a real probe worker |
| child_inspector.rs | `child_inspector_terminal_siblings_scroll_and_approval_restore_view` | Picker, Inspector, prompt and Composer draft across siblings, paging, an approval and a resize |
| child_inspector.rs | `child_inspector_root_transition_restores_composer_without_history_leak` | A new root Session closes the Inspector and returns focus; nothing recommitted |
| child_inspector.rs | `a_wake_with_an_inspector_scroll_and_a_resize_draws_exactly_once` | Counts terminal draws for one wake: the frame loop |
| child_inspector.rs | `child_inspector_resize_does_not_recommit_existing_root_history` | Scrollback commit with the Inspector open across a resize |
| agent_events.rs | `running_agent_is_visible_and_pulses_while_root_idle` | Clock, phase and theme reach the viewport block; the header colour comes from the definition and theme |
| agent_events.rs | `child_inspector_navigation_preserves_root_and_commits_once` | Picker, Inspector and scrollback commits; Ctrl-C scoped to the viewed child |
| agent_blocks.rs | `opening_and_closing_the_inspector_keeps_the_agent_blocks_projection` | The Inspector's full-width projection must not invalidate the viewport block's cache |
| agent_blocks.rs | `agent_visibility_badges_and_completion_follow_events_without_runtime_commands` | Picker hides a child, badges, pulse, scrollback commit once across resize and theme |
| agent_blocks.rs | `terminal_agent_outcome_remains_readable_with_long_labels_in_view_and_history` | Viewport, Inspector and history at four widths |
| todo_checklist.rs | `a_draw_after_an_applied_publish_shows_the_new_checklist_with_a_matching_layout` | Frame step then layout then draw ordering |
| todo_checklist.rs | `a_publish_is_applied_by_the_frame_that_draws_so_layout_and_rows_show_the_new_checklist` | The frame applies the publish before it measures and draws |
| todo_checklist.rs | `one_draw_shows_a_resized_checklist_clamped_and_the_next_draw_changes_nothing` | Counts terminal draws for one resized frame |
| todo_checklist.rs | `todo_keys_keep_composer_focus_draft_and_cursor` | Ctrl-T, PageDown, PageUp and typing through the Composer |
| todo_checklist.rs | `todo_view_resets_only_for_session_clear_approval_or_replacement` | Approval collapse and ignored toggle, new Session, clear; only the first two are covered below (`realm/steps/tests.rs::a_question_never_collapses_the_checklist_but_an_approval_after_one_does`) |
| todo_checklist.rs | `todo_picker_precedence_and_resize_preserve_usable_layout` | Picker, Composer, checklist and layout over a resize sweep |
| status_bar.rs | `a_later_failed_probe_keeps_the_previous_snapshot` | Runtime wiring in `run/git.rs::git_probe_finished`; no lower test |
| status_bar.rs | `model_switch_updates_the_status_bar` | A Picker pick reaches the Status Bar through the Agent Store |
| status_bar.rs | `turn_ending_requests_a_probe_and_shows_its_snapshot` | Frame step: work ending requests a probe whose snapshot shows |
| status_bar.rs | `a_probe_result_reaches_the_status_bar_at_the_start_of_the_next_frame` | Background message drained at the start of a frame |
| status_bar.rs | `a_publish_between_frames_is_shown_by_the_next_frame_tick_without_any_event` | Frame step: a publish between frames is applied by the next Tick |
| status_bar.rs | `a_new_root_takes_effect_once_and_frames_over_an_unchanged_root_repeat_nothing` | Frames over an unchanged root: scrollback, draft and commands across Ticks |
| status_bar.rs | `a_frame_notices_the_agent_is_gone_fails_the_awaiting_submission_and_shows_the_error` | Frame notices a dropped Live Session; the step halves are in `steps/apply_tests.rs`, the detection is the frame |
| status_bar.rs | `restorations_buffered_while_awaiting_land_ahead_of_the_draft_when_the_agent_closes` | Frame wiring of agent-gone with buffered restorations |
| status_bar.rs | `an_outcome_published_just_before_the_agent_closes_still_settles_the_submission` | Order of settling versus agent-gone within one frame |
| status_bar.rs | `a_frame_quits_when_the_agent_is_gone_and_nothing_is_left_to_send` | Frame wiring of agent-gone to quit |
| status_bar.rs | `a_probe_result_is_applied_by_the_frame_tick_without_a_wake_event` | Frame step: background probe result applied by a Tick |
| status_bar.rs | `file_search_results_from_the_background_are_applied_by_the_frame_tick_without_a_wake_event` | Frame step: background file search applied by a Tick |
| status_bar.rs | `toggling_the_checklist_between_a_publish_and_the_tick_draws_both_from_one_root` | Frame step ordering: publish, toggle, then one draw |
| status_bar.rs | `a_session_published_before_the_loop_starts_is_shown_without_another_publish` | `run_loop` shows a Session published before it started |
| status_bar.rs | `startup_runs_one_probe` | Startup probe by a real worker thread |
| status_bar.rs | `turn_endings_while_a_probe_runs_queue_exactly_one_rerun` | Real probe worker with the frame step; the schedule alone is `git_probe.rs::requests_while_running_collapse_into_one_queued_rerun` |
| status_bar.rs | `the_probe_gets_the_working_directory_and_configured_timeout` | Runtime hands its startup metadata to the probe; `git_probe.rs::spawn_hands_the_probe_its_root_and_timeout` covers only `spawn` |
| publish_sync.rs | `a_new_root_publish_and_its_acceptance_in_one_observation_unlock_the_composer` | A new root and the acceptance of `/clear` observed together; no step test spans the two |
| publish_sync.rs | `an_interrupted_turn_stays_interrupted_when_a_publish_changes_nothing` | Ctrl-C key to hold to later publishes |
| publish_sync.rs | `ctrl_c_while_awaiting_with_an_idle_root_survives_a_child_publish` | Ctrl-C while awaiting, then a child publish |
| publish_sync.rs | `a_new_session_id_resets_the_prompt_and_the_transcript` | Focus, draw and scrollback across a new Session id |
| publish_sync.rs | `the_prompt_stays_armed_across_an_unrelated_child_publish` | Child publish with a prompt on screen, in the frame |
| publish_sync.rs | `an_approval_decided_in_a_child_retires_the_prompt_once` | Focus handed back after a child decides; no re-queue on later publishes |
| publish_sync.rs | `a_prompt_in_a_published_session_is_shown_without_any_event` | Focus moves to a prompt published without an event |
| publish_sync.rs | `published_mode_drives_the_mode_line_and_a_blank_mode_changes_nothing` | Publish to Mode Line through the Agent Store |
| publish_sync.rs | `an_identical_failure_after_a_resubmit_is_shown_again_even_if_a_version_was_skipped` | A cleared and re-set failure in one publish; the step test has the two publishes apart |
| publish_sync.rs | `builtin_picker_permissions_exit_and_clear_act_exactly_once` | Each built-in outcome acts once across many publishes; `steps/apply_tests.rs::a_builtin_outcome_opens_a_picker_the_permissions_panel_or_quits` asserts the first action only |
| published_state.rs | `the_terminal_size_is_read_once_per_draw_and_stays_until_the_next` | The Runtime reads the terminal once per draw |
| published_state.rs | `a_question_does_not_accept_keys_before_it_has_been_drawn` | Focus and keys with a question not yet drawn |
| published_state.rs | `the_question_stays_armed_across_an_unrelated_child_publish` | Child publish with a question on screen, in the frame |
| published_state.rs | `restorations_appear_in_the_publish_that_fails_the_submission` | Failure and a restoration in one publish: the step test has them in two |
| published_state.rs | `a_batch_buffered_across_the_wait_lands_behind_the_batch_of_the_settling_publish` | Order of two restoration batches (B, A, draft); no lower test |
| published_state.rs | `ctrl_c_over_a_live_error_shows_interrupted_until_the_turn_inputs_change` | no single lower test spans Ctrl-C over a live error and the turn-input reset; pieces: `store/turn.rs::an_override_wins_over_a_live_error_while_the_inputs_are_unchanged`, `an_override_lapses_when_a_turn_input_changes` and `each_turn_input_slice_lapses_an_override_and_nothing_else_does`; `steps/tests.rs::a_child_publish_moves_the_children_but_not_the_turn_inputs` |
| published_state.rs | `a_plain_end_of_work_probes_git_once` | Frame step with a real probe worker |
| published_state.rs | `work_ending_under_a_shown_error_still_probes_git` | Frame step with a real probe worker |
| published_state.rs | `a_root_that_starts_waiting_after_a_child_leaves_the_childs_prompt_shown` | Prompt order across root and child, drawn |
| published_state.rs | `a_root_compaction_keeps_the_prompt_order_and_the_delivered_outcomes` | Prompt order and delivered outcomes across a compaction, drawn |
| published_state.rs | `after_a_clear_the_new_sessions_streamed_lines_reach_scrollback_and_the_old_ones_do_not_replay` | Scrollback across `/clear` |
| published_state.rs | `todos_rebuilt_with_the_same_content_keep_the_checklist_scroll_and_replaced_ones_reset_it_once` | Checklist scroll across publishes; `steps/tests.rs::the_todo_list_compares_by_value_not_by_pointer` covers the comparison only |
| published_state.rs | `the_shown_prompt_is_measured_at_the_frames_width` | The prompt is measured at the frame width through the layout |
| published_state.rs | `the_layout_sizes_the_prompt_from_the_rows_the_prompt_wants` | Layout gives the prompt its rows and follows a changed body. Split in the pruning into two kept tests, `the_prompt_gets_the_rows_it_wants` and `a_second_call_changes_the_prompts_body_and_the_layout_follows`; listed once under its old name |
| mode_line.rs | `ticks_inside_the_window_keep_the_exit_prompt` | The 1500 ms exit window against the Runtime clock; no lower test asserts the boundary |
| mode_line.rs | `ticks_past_the_window_restore_the_mode_line` | The 1500 ms exit window against the Runtime clock |
| mode_line.rs | `a_second_press_inside_the_window_quits` | The 1500 ms exit window against the Runtime clock |
| mode_line.rs | `a_press_after_the_window_arms_again_instead_of_quitting` | The 1500 ms exit window against the Runtime clock |
| mode_line.rs | `running_a_built_in_from_the_command_picker_disarms_the_exit_prompt` | A Picker action disarms the exit held in the UI Store |
| mode_line.rs | `submitting_disarms_the_exit_prompt` | A submission disarms the exit held in the UI Store |
| mode_line.rs | `a_mode_change_while_armed_shows_once_the_window_ends` | A publish while the exit prompt shows, then the window ends |
| mode_line.rs | `input_limit_error_reaches_the_activity_row_without_waiting_for_a_tick` | The too-large rejection reaches the Activity Row through the submit path |
| view_render.rs | `view_calls_draw_with_height_for_exact_height` | The viewport height the Runtime hands the terminal |
| view_render.rs | `view_height_grows_with_composer_lines` | Keys in the Composer to the viewport height drawn |
| view_render.rs | `view_height_caps_at_terminal_height` | Keys in the Composer to the viewport height, capped |
| view_render.rs | `a_signal_quits_the_run_loop_despite_an_unsent_draft_and_an_open_question` | `run_loop` honours the external quit flag |
| view_render.rs | `run_loop_inserts_startup_banner_before_rendering` | `run_loop` order: banner, then render |
| view_render.rs | `render_includes_stream_status_and_composer_areas` | Whole-frame row order through the terminal |
| view_render.rs | `main_view_stays_panel_less_with_separator_composer_and_plain_status` | Whole-frame look through the terminal |
| view_render.rs | `rendering_with_picker_replaces_status_area_without_changing_projection` | Picker in the footer over the live projection and the viewport height |
| view_render.rs | `theme_picker_renders_inline_list_rows` | Modal viewport height and rows through the terminal |
| view_render.rs | `active_picker_hides_status_text_rendering` | A Picker hides the Activity text while streaming |
| view_render.rs | `mode_line_stays_visible_with_a_picker_open` | Mode Line below an open Picker, drawn |
| stream_replanning.rs | `streaming_text_tick_updates_activity_without_replanning_projection` | Frame step: a Tick over streaming text keeps the plan |
| stream_replanning.rs | `running_thinking_replans_the_projection_on_every_phase` | Frame step: the phase reaches the plan while reasoning runs |
| stream_replanning.rs | `the_phase_replans_only_while_the_published_turns_have_running_reasoning` | Frame step: the phase input follows the published turns |
| stream_replanning.rs | `a_reasoning_turn_replans_the_stream_at_most_four_times_a_second` | Frame clock to phase rate |
| stream_replanning.rs | `flush_stable_uncommitted_lines_use_same_projection_params_as_live_render` | Scrollback flush on restore uses the live theme and width |
| stream_replanning.rs | `representative_session_history_matches_previously_streamed_stable_lines` | Restored scrollback equals the streamed lines |
| stream_replanning.rs | `composer_changed_replans_latest_session_without_new_snapshot` | A Composer edit changes the layout, which commits more lines |
| stream_replanning.rs | `composer_changed_does_not_commit_streaming_partial_tail` | The same with a streaming partial tail |
| stream_replanning.rs | `restore_flushes_stable_uncommitted_lines` | Terminal restore flushes the lines a failed insert left |
| stream_replanning.rs | `restore_does_not_flush_unstable_streaming_partial` | Terminal restore leaves an unstable partial |
| stream_projection.rs | `streaming_snapshot_updates_live_projection_without_committed_history` | Publish to live tail and commit cursor, through the frame |
| stream_projection.rs | `finalized_snapshot_commits_history_through_terminal` | Publish to terminal insert and commit cursor |
| stream_projection.rs | `new_session_snapshot_resets_stale_committed_cursor_state` | A new Session resets the commit cursor held in the UI Store |
| stream_projection.rs | `empty_new_session_clears_previous_stream_content` | The same for an empty new Session |
| stream_projection.rs | `waiting_input_grows_scrolls_and_shrinks_the_rendered_viewport` | Viewport height and scrollback commits as a waiting input grows and settles |
| stream_projection.rs | `waiting_viewport_reflows_on_resize_and_reserves_controls_until_rejection` | Viewport reflow on resize with a Picker and a rejection |
| scrollback.rs | `a_child_only_publish_inserts_nothing_and_leaves_the_root_frame_unchanged` | Scrollback commit behaviour through the terminal: each stable line once across publishes, resizes, theme changes and the Inspector; inherently Runtime-level |
| scrollback.rs | `a_child_only_publish_does_not_re_plan_or_re_cut_the_root_stream_section` | Scrollback commit behaviour through the terminal: each stable line once across publishes, resizes, theme changes and the Inspector; inherently Runtime-level |
| scrollback.rs | `scrollback_receives_each_stable_line_once_across_resize_theme_change_and_the_inspector` | Scrollback commit behaviour through the terminal: each stable line once across publishes, resizes, theme changes and the Inspector; inherently Runtime-level |
| scrollback.rs | `stable_lines_are_inserted_once_over_many_publishes` | Scrollback commit behaviour through the terminal: each stable line once across publishes, resizes, theme changes and the Inspector; inherently Runtime-level |
| scrollback.rs | `a_theme_change_re_renders_the_stream_section_without_committing_it_again` | Scrollback commit behaviour through the terminal: each stable line once across publishes, resizes, theme changes and the Inspector; inherently Runtime-level |
| scrollback.rs | `view_does_not_replan_the_stream_section` | Scrollback commit behaviour through the terminal: each stable line once across publishes, resizes, theme changes and the Inspector; inherently Runtime-level |
| scrollback.rs | `resize_between_commits_never_duplicates_or_drops_scrollback` | Scrollback commit behaviour through the terminal: each stable line once across publishes, resizes, theme changes and the Inspector; inherently Runtime-level |
| scrollback.rs | `delegated_result_delivered_after_later_turns_is_committed_once_in_delivery_order` | Scrollback commit behaviour through the terminal: each stable line once across publishes, resizes, theme changes and the Inspector; inherently Runtime-level |
| scrollback.rs | `delegated_result_is_committed_only_once_accepted_even_if_delivery_reverts` | Scrollback commit behaviour through the terminal: each stable line once across publishes, resizes, theme changes and the Inspector; inherently Runtime-level |
| scrollback.rs | `resize_across_delegated_result_delivery_never_duplicates_or_drops_scrollback` | Scrollback commit behaviour through the terminal: each stable line once across publishes, resizes, theme changes and the Inspector; inherently Runtime-level |
| scrollback.rs | `resize_inside_streaming_answer_after_item_cards_keeps_scrollback_exact` | Scrollback commit behaviour through the terminal: each stable line once across publishes, resizes, theme changes and the Inspector; inherently Runtime-level |
| scrollback.rs | `resize_after_new_session_never_replays_the_previous_sessions_scrollback` | Scrollback commit behaviour through the terminal: each stable line once across publishes, resizes, theme changes and the Inspector; inherently Runtime-level |
| runtime_lifecycle.rs | `validation_app_mounts_initial_components` | The mounted set and initial focus of the App |
| runtime_lifecycle.rs | `run_restores_terminal_when_initial_view_fails` | `run` restores the terminal on failure |
| runtime_lifecycle.rs | `startup_banner_is_inserted_once_before_first_view` | The banner reaches scrollback once; `views/banner.rs` covers only its lines |
| runtime_lifecycle.rs | `current_theme_name_tracks_configured_theme` | Startup theme reaches the UI Store through the Runtime build |
| runtime_lifecycle.rs | `status_changes_on_submit_snapshot_interrupt_and_error` | Submit, publish, Ctrl-C and error through the Activity Row and Status Bar |
| runtime_lifecycle.rs | `activity_row_hides_after_the_next_submit` | A submit clears the error shown; the clearing is the Runtime submit path |
| runtime_lifecycle.rs | `activity_text_spins_while_streaming` | The frame clock drives the spinner phase every 250 ms |
| frame_tick.rs | `the_cursor_cell_alternates_every_500_ms_of_clock_time` | Frame tick, draw count, cursor blink or focus derivation: the frame loop itself |
| frame_tick.rs | `an_idle_run_draws_once_per_frame_tick` | Frame tick, draw count, cursor blink or focus derivation: the frame loop itself |
| frame_tick.rs | `ticks_queued_during_a_slow_draw_merge_into_it` | Frame tick, draw count, cursor blink or focus derivation: the frame loop itself |
| frame_tick.rs | `a_tick_soon_after_a_frame_that_fits_the_interval_still_draws` | Frame tick, draw count, cursor blink or focus derivation: the frame loop itself |
| frame_tick.rs | `ticks_stacked_behind_a_slow_frame_draw_once` | Frame tick, draw count, cursor blink or focus derivation: the frame loop itself |
| frame_tick.rs | `a_key_queued_behind_stacked_ticks_is_handled_and_drawn_by_the_next_frame` | Frame tick, draw count, cursor blink or focus derivation: the frame loop itself |
| frame_tick.rs | `a_streaming_run_draws_at_most_once_per_frame` | Frame tick, draw count, cursor blink or focus derivation: the frame loop itself |
| frame_tick.rs | `the_cursor_does_not_flicker_when_frames_come_faster_than_the_blink` | Frame tick, draw count, cursor blink or focus derivation: the frame loop itself |
| frame_tick.rs | `a_cleared_composer_keeps_a_hidden_cursor_hidden` | Frame tick, draw count, cursor blink or focus derivation: the frame loop itself |
| frame_tick.rs | `a_polled_event_without_a_message_still_moves_focus_to_the_derived_screen` | Frame tick, draw count, cursor blink or focus derivation: the frame loop itself |
| footer_rows.rs | `a_tool_progress_publish_leaves_the_status_and_mode_rows_unchanged` | The three footer components share one Runtime; a tool progress publish rebuilds none |
| footer_rows.rs | `a_child_only_publish_does_not_rebuild_the_footer_rows` | A child publish rebuilds none of the footer rows |
| footer_rows.rs | `each_footer_row_rebuilds_only_for_its_own_change` | Git, mode and spinner each reach only their own row |
| footer_rows.rs | `an_open_agents_picker_refreshes_when_the_root_delivers_a_childs_result` | Picker rows follow the root delivering a result; `picker/tests/modal.rs::the_agents_rows_follow_the_children_while_it_is_open` covers only a new child |
| footer_rows.rs | `an_open_agents_picker_empties_when_a_new_session_clears_the_children` | Picker rows follow a new Session clearing the children |
| live_tool_progress.rs | `live_shell_output_renders_while_the_tool_is_running_and_disappears_when_it_settles` | A progress change replans the Stream Section and settling drops it; `views/stream_section.rs` has no progress case |
