# Runtime test ledger

Each Runtime test (`src/ui/realm/run/tests/`) moved intact from the old Model harness is decided here: DELETE (a lower-layer test already asserts the rule), PORT (the rule was not covered below; moved to the owner, then the Runtime copy deleted) or KEEP (genuine cross-component wiring). Covering paths are relative to `src/ui/`; `(new)` marks a test added by this task.

## Group 1

Files: file_picker, command_picker, composer_history, model_theme_picker, provider_picker, mode_picker, picker_state, file_reference, builtin_commands, skill_commands, input_edge_cases, submission.

| file | test | verdict | covering or new test |
|---|---|---|---|
| file_picker.rs | `opening_file_picker_builds_results_from_current_working_directory` | DELETE | `realm/components/picker/tests/files.rs::results_from_the_search_fill_the_list_on_tick` |
| file_picker.rs | `opening_file_picker_shows_loading_without_scan_completion` | DELETE | `realm/components/picker/tests/files.rs::results_from_the_search_fill_the_list_on_tick` |
| file_picker.rs | `selecting_loading_file_picker_row_closes_without_inserting` | DELETE | `realm/components/picker/tests/files.rs::enter_on_the_loading_row_or_no_match_closes_without_inserting` |
| file_picker.rs | `file_reference_search_completion_populates_results` | DELETE | `realm/components/picker/tests/files.rs::results_from_the_search_fill_the_list_on_tick` |
| file_picker.rs | `closing_file_picker_ignores_late_search_completion` | DELETE | `realm/components/picker/tests/files.rs::closing_cancels_the_search_and_a_late_result_is_dropped` |
| file_picker.rs | `search_completion_preserves_current_file_query` | DELETE | `realm/components/picker/tests/files.rs::a_result_that_arrives_after_typing_ranks_with_the_typed_query` |
| file_picker.rs | `stale_file_reference_search_generation_is_ignored` | DELETE | `realm/components/picker/tests/files.rs::a_superseded_search_is_ignored_and_the_picker_stays_open` |
| file_picker.rs | `bare_file_picker_query_shows_results_after_scan_completion` | DELETE | `realm/components/picker/tests/files.rs::results_from_the_search_fill_the_list_on_tick` |
| file_picker.rs | `file_picker_query_updates_ranked_results` | DELETE | `realm/components/picker/tests/files.rs::the_query_is_what_follows_the_at_in_the_draft` |
| file_picker.rs | `pasting_file_reference_query_updates_picker_query_and_results` | DELETE | `realm/components/picker/tests/files.rs::the_query_is_what_follows_the_at_in_the_draft`; `realm/components/composer/tests/pickers.rs::the_file_picker_leaves_typing_backspace_and_paste_to_the_composer` |
| file_picker.rs | `file_picker_append_after_a_newline_keeps_the_draft_height_and_ranks_the_query` | DELETE | `realm/components/picker/tests/files.rs::a_newline_neither_closes_the_picker_nor_changes_the_query`; `realm/components/composer/tests/rendering.rs::it_measures_the_lines_of_the_draft` |
| file_picker.rs | `file_picker_backspace_keeps_the_draft_height_and_reranks_the_query` | DELETE | `realm/components/picker/tests/files.rs::the_query_is_what_follows_the_at_in_the_draft`; `realm/components/picker/tests/files.rs::a_newline_neither_closes_the_picker_nor_changes_the_query` |
| file_picker.rs | `deleting_bare_file_reference_trigger_closes_picker` | DELETE | `realm/components/picker/tests/files.rs::backspace_over_the_at_closes_the_picker` |
| file_picker.rs | `deleting_newline_after_bare_file_reference_keeps_picker_open` | DELETE | `realm/components/picker/tests/files.rs::a_newline_neither_closes_the_picker_nor_changes_the_query` |
| file_picker.rs | `deleting_newline_after_file_reference_query_preserves_picker_query` | DELETE | `realm/components/picker/tests/files.rs::a_newline_neither_closes_the_picker_nor_changes_the_query` |
| file_picker.rs | `backspacing_file_reference_query_with_spaces_updates_query_without_closing` | DELETE | `realm/components/picker/tests/files.rs::enter_replaces_the_token_up_to_the_cursor_with_the_reference_and_closes`; `realm/components/picker/tests/files.rs::the_query_is_what_follows_the_at_in_the_draft` |
| file_picker.rs | `file_picker_enter_with_no_match_closes_without_submit` | DELETE | `realm/components/picker/tests/files.rs::enter_on_the_loading_row_or_no_match_closes_without_inserting` |
| file_picker.rs | `a_file_request_with_no_at_before_the_cursor_leaves_the_composer_free_to_submit` | DELETE | `realm/components/picker/tests/files.rs::a_request_with_no_at_before_the_cursor_opens_nothing`; `realm/components/composer/tests/submission.rs::plain_enter_sends_the_draft_to_the_agent_and_keeps_it_until_it_is_accepted` |
| file_picker.rs | `a_reference_in_a_multi_line_draft_leaves_the_cursor_after_it` | PORT | `realm/components/composer/tests/submission.rs::an_outside_edit_in_a_multi_line_draft_puts_the_cursor_on_its_own_line` (new); picker half: `realm/components/picker/tests/files.rs::enter_keeps_what_follows_the_cursor` |
| command_picker.rs | `command_picker_runs_a_builtin_at_once_and_the_agent_opens_its_modal` | DELETE | `realm/components/picker/tests/commands.rs::enter_on_a_built_in_submits_it_alone_and_leaves_the_users_draft`; `realm/steps/apply_tests.rs::a_builtin_outcome_opens_a_picker_the_permissions_panel_or_quits`; kept Runtime wiring: `realm/run/tests/builtin_commands.rs::builtin_submissions_open_pickers_only_after_the_agent_accepts` |
| command_picker.rs | `command_picker_help_opens_a_read_only_modal_that_hides_the_composer` | DELETE | `realm/components/picker/tests/modal.rs::help_closes_on_q_or_question_mark_and_has_nothing_to_filter`; `realm/run/tests/command_picker.rs::a_modal_hides_the_composer_and_returns_the_draft_untouched_on_close` (kept) |
| command_picker.rs | `a_modal_hides_the_composer_and_returns_the_draft_untouched_on_close` | KEEP | Runtime wiring: a Modal in the Picker hides the Composer draw and takes its keys; the draft survives close |
| command_picker.rs | `every_modal_is_titled_and_hides_the_composer` | KEEP | Runtime wiring: each Modal kind hides the Composer and Esc brings it back |
| command_picker.rs | `backspace_on_an_empty_command_query_dismisses_the_picker` | DELETE | `realm/components/picker/tests/commands.rs::deleting_the_slash_closes_the_picker_and_brings_the_draft_back`; `realm/components/composer/tests/pickers.rs::the_command_picker_leaves_typing_and_backspace_to_the_composer` |
| command_picker.rs | `backspace_only_dismisses_the_command_picker_once_the_query_is_empty` | DELETE | `realm/components/picker/tests/commands.rs::the_query_follows_a_deleted_character_back_to_a_wider_list`; `realm/components/picker/tests/commands.rs::deleting_the_slash_closes_the_picker_and_brings_the_draft_back` |
| command_picker.rs | `help_picker_renders_minimal_shortcuts_only` | PORT | `realm/components/picker/tests/modal.rs::the_help_modal_lists_the_minimal_shortcuts_only` (new) |
| command_picker.rs | `unknown_slash_submission_is_sent_raw` | DELETE | `store/agent/submission.rs::submit_sends_the_command_and_records_the_wait`; `realm/submit.rs::the_text_is_sent_unchanged_and_awaits_the_answer` (new) |
| command_picker.rs | `command_picker_unknown_query_commits_editable_text_without_submitting` | DELETE | `realm/components/picker/tests/commands.rs::enter_on_an_unmatched_query_keeps_it_as_editable_text` |
| command_picker.rs | `slash_picker_previews_the_highlighted_row_and_escape_restores_the_draft` | DELETE | `realm/components/picker/tests/commands.rs::down_previews_the_next_row_in_the_draft_and_up_goes_back`; `realm/components/picker/tests/commands.rs::escape_puts_the_draft_back_with_the_cursor_at_the_start_and_sends_nothing` |
| command_picker.rs | `picker_builtin_runs_without_the_draft_and_the_draft_survives` | DELETE | `realm/components/picker/tests/commands.rs::enter_on_a_built_in_submits_it_alone_and_leaves_the_users_draft`; `realm/steps/apply_tests.rs::a_built_in_run_from_the_picker_leaves_the_draft_and_the_history_alone` (new) |
| command_picker.rs | `a_failed_picker_builtin_keeps_the_draft_and_unlocks_the_composer` | DELETE | `realm/steps/apply_tests.rs::a_rejected_submission_shows_the_failure_and_keeps_the_draft`; `realm/components/composer/tests/submission.rs::the_composer_is_locked_exactly_while_a_submission_is_awaiting` |
| command_picker.rs | `escape_restores_the_draft_with_the_cursor_at_the_start` | DELETE | `realm/components/picker/tests/commands.rs::escape_puts_the_draft_back_with_the_cursor_at_the_start_and_sends_nothing` |
| command_picker.rs | `unmatched_slash_query_stays_editable_after_enter` | DELETE | `realm/components/picker/tests/commands.rs::enter_on_an_unmatched_query_keeps_it_as_editable_text`; `realm/components/composer/tests/pickers.rs::a_slash_with_a_picker_closed_again_is_ordinary_text` |
| command_picker.rs | `slash_in_a_multiline_draft_is_ordinary_text` | DELETE | `realm/components/composer/tests/pickers.rs::typing_slash_inside_text_remains_normal_input`; `realm/components/picker/tests/commands.rs::asking_for_the_command_picker_on_a_multi_line_draft_opens_nothing` |
| composer_history.rs | `up_recalls_accepted_submissions_newest_first_and_stops_at_the_oldest` | DELETE | `store/composer/tests.rs::older_walks_newest_first_and_stops_at_the_oldest`; `realm/components/composer/tests/history_intents.rs::up_on_a_single_line_draft_recalls_the_older_entry` |
| composer_history.rs | `down_walks_back_and_returns_the_draft_the_user_had` | DELETE | `store/composer/tests.rs::newer_walks_back_and_returns_the_draft_the_user_had`; `realm/components/composer/tests/history_intents.rs::down_walks_back_to_the_draft_put_aside` |
| composer_history.rs | `a_failed_submission_is_not_recorded` | PORT | `realm/steps/apply_tests.rs::a_rejected_submission_is_not_recorded_in_history` (new) |
| composer_history.rs | `a_built_in_run_from_the_command_picker_is_not_recorded` | PORT | `realm/steps/apply_tests.rs::a_built_in_run_from_the_picker_leaves_the_draft_and_the_history_alone` (new) |
| composer_history.rs | `a_typed_built_in_that_the_agent_accepts_is_recorded` | PORT | `realm/steps/apply_tests.rs::an_accepted_built_in_typed_in_the_composer_is_recorded_like_any_turn` (new) |
| composer_history.rs | `the_same_text_submitted_twice_in_a_row_is_stored_once` | DELETE | `store/composer/tests.rs::the_same_text_accepted_twice_in_a_row_is_stored_once` |
| composer_history.rs | `editing_a_recalled_entry_makes_it_an_ordinary_draft` | DELETE | `store/composer/tests.rs::editing_a_recalled_entry_makes_it_an_ordinary_draft` |
| composer_history.rs | `down_on_a_non_empty_draft_outside_history_does_nothing` | DELETE | `realm/components/composer/tests/history_intents.rs::down_on_a_non_empty_draft_outside_history_does_nothing` |
| composer_history.rs | `ctrl_n_on_an_empty_composer_does_not_open_the_agents_picker` | DELETE | `realm/components/composer/tests/history_intents.rs::only_plain_down_on_an_empty_draft_opens_the_agents_picker` |
| composer_history.rs | `history_survives_clear` | DELETE | `store/composer/tests.rs::history_survives_clear` |
| composer_history.rs | `clearing_a_recalled_entry_starts_the_history_over` | DELETE | `store/composer/tests.rs::clearing_a_recalled_entry_starts_the_history_over` |
| composer_history.rs | `down_after_clearing_a_recalled_entry_does_not_restore_the_old_draft` | DELETE | `store/composer/tests.rs::clearing_a_recalled_entry_starts_the_history_over` (asserts `!newer()`); `realm/components/composer/tests/history_intents.rs::only_plain_down_on_an_empty_draft_opens_the_agents_picker` |
| composer_history.rs | `history_intents_are_ignored_while_the_composer_is_not_free` | KEEP | Runtime wiring: a Question Prompt holds the keys, so history keys do not reach the Composer (the awaiting half is also at `realm/components/composer/tests/history_intents.rs::history_is_not_recalled_by_a_locked_composer`) |
| composer_history.rs | `history_intents_are_ignored_while_an_approval_is_active` | KEEP | Runtime wiring: an approval on screen holds Up/Down; the Composer is not recalled |
| model_theme_picker.rs | `model_selection_sends_set_model` | PORT | `realm/components/picker/tests/modal.rs::a_model_pick_is_pending_so_the_picker_reopens_on_it_before_any_session` (new, exact id); `realm/components/status_bar.rs::the_row_shows_the_model_and_git` (pending shown) |
| model_theme_picker.rs | `theme_selection_changes_live_theme_state` | DELETE | `realm/components/picker/tests/modal.rs::selecting_a_theme_changes_it_in_the_ui_store_and_sends_nothing` |
| model_theme_picker.rs | `current_selection_marker_appears_in_model_and_theme_row_data` | PORT | `realm/components/picker/tests/modal.rs::the_models_list_the_sessions_provider_and_the_themes_mark_the_one_in_force` (new) |
| model_theme_picker.rs | `theme_selection_does_not_send_an_agent_command` | DELETE | `realm/components/picker/tests/modal.rs::selecting_a_theme_changes_it_in_the_ui_store_and_sends_nothing` |
| model_theme_picker.rs | `theme_selection_updates_live_component_styles` | KEEP | Runtime wiring: a theme pick restyles the mounted Composer, Status Bar and Mode Line |
| model_theme_picker.rs | `model_picker_select_preserves_current_selection_by_default` | PORT | `realm/components/picker/tests/modal.rs::the_models_start_on_the_model_in_force_and_enter_sends_it_unchanged` (new) |
| model_theme_picker.rs | `theme_picker_select_preserves_current_selection_by_default` | PORT | `realm/components/picker/tests/modal.rs::the_models_list_the_sessions_provider_and_the_themes_mark_the_one_in_force` (new) |
| model_theme_picker.rs | `reopening_model_picker_before_snapshot_uses_pending_selection` | PORT | `realm/components/picker/tests/modal.rs::a_model_pick_is_pending_so_the_picker_reopens_on_it_before_any_session` (new) |
| model_theme_picker.rs | `failed_model_send_does_not_set_pending_selection` | PORT | `realm/components/picker/tests/modal.rs::a_model_the_agent_cannot_be_sent_is_not_marked_current` (new); `store/agent/submission.rs::a_model_that_cannot_be_sent_is_not_pending` |
| model_theme_picker.rs | `a_modal_picker_takes_focus_from_the_screen_and_gives_it_back_on_close` | KEEP | Runtime wiring: Screen focus moves to the Picker for a Modal and back to the Composer on close |
| model_theme_picker.rs | `the_down_key_on_an_empty_draft_opens_the_agents_picker_over_real_children` | KEEP | Runtime wiring: Down in the Composer opens the Picker over the Agent Store's children |
| provider_picker.rs | `provider_chain_sends_the_exact_model_id` | DELETE | `realm/components/picker/tests/modal.rs::the_providers_chain_picks_a_provider_then_one_of_its_models` |
| provider_picker.rs | `escape_at_each_provider_step_sends_no_command` | DELETE | `realm/components/picker/tests/modal.rs::escape_drops_the_whole_providers_chain_at_either_step` |
| provider_picker.rs | `provider_chain_is_navigable_with_real_keys` | DELETE | `realm/components/picker/tests/modal.rs::the_providers_chain_picks_a_provider_then_one_of_its_models`; `realm/components/picker/tests/modal.rs::escape_drops_the_whole_providers_chain_at_either_step`; `realm/components/picker/tests/modal.rs::a_provider_without_a_credential_says_why_and_ends_the_chain` |
| provider_picker.rs | `missing_provider_hint_renders_and_picking_it_shows_the_error` | DELETE | `realm/components/picker/tests/modal.rs::a_provider_without_a_credential_says_why_and_ends_the_chain` |
| provider_picker.rs | `status_bar_holds_through_a_cross_provider_send_then_shows_the_new_id` | PORT | `store/agent/submission.rs::a_cross_provider_pick_is_sent_but_not_shown_until_the_session_carries_it` (new); `store/agent.rs::model_name_is_pending_then_the_sessions_then_the_startup_name` |
| provider_picker.rs | `model_picker_lists_the_snapshots_provider_after_a_switch` | PORT | `realm/components/picker/tests/modal.rs::the_models_list_the_sessions_provider_and_the_themes_mark_the_one_in_force` (new) |
| provider_picker.rs | `status_bar_reverts_after_an_error` | DELETE | `realm/steps/apply_tests.rs::an_agent_error_drops_the_pending_model_once_and_a_later_pick_survives_it`; `store/agent.rs::model_name_is_pending_then_the_sessions_then_the_startup_name` |
| provider_picker.rs | `the_current_model_is_read_when_a_provider_is_chosen_not_when_the_chain_opens` | PORT | `realm/components/picker/tests/modal.rs::the_providers_chain_reads_the_model_in_force_when_a_provider_is_chosen` (new) |
| mode_picker.rs | `mode_picker_includes_modes_and_starts_on_current_mode` | DELETE | `realm/slash/catalog.rs::mode_catalog_preserves_order_and_marks_current`; `realm/slash/picker.rs::current_item_starts_selected_when_present` |
| mode_picker.rs | `mode_selection_sends_set_mode_and_waits_for_acknowledgement` | DELETE | `realm/components/picker/tests/modal.rs::selecting_a_mode_sends_set_mode_and_closes`; `realm/components/picker/tests/modal.rs::a_picked_mode_is_shown_only_once_a_session_carries_it` (new; the shown mode stays until a Session carries it); `store/agent.rs::mode_is_the_sessions_once_published_else_the_startup_mode` |
| mode_picker.rs | `cycle_mode_sends_next_mode_without_submitting_composer_text` | DELETE | `realm/components/composer/tests/submission.rs::backtab_sends_the_next_mode_without_submitting_the_draft` |
| mode_picker.rs | `cycle_mode_wraps_around_to_first_mode` | DELETE | `realm/components/composer/tests/submission.rs::backtab_wraps_around_to_the_first_mode` |
| mode_picker.rs | `cycle_mode_is_ignored_while_picker_is_open` | DELETE | `realm/components/composer/tests/submission.rs::backtab_is_ignored_while_a_modal_picker_is_open` |
| picker_state.rs | `startup_selection_metadata_is_stored_in_ui_model_state` | DELETE | asserted private Runtime fields only; its behaviour (startup profile and model feed the Modal catalogs) is `realm/components/picker/tests/modal.rs::the_models_start_on_the_model_in_force_and_enter_sends_it_unchanged` (new) |
| picker_state.rs | `picker_marks_exactly_one_current_entry_for_the_default_model_of_each_provider` | PORT | `realm/slash/catalog.rs::the_default_model_of_each_provider_is_one_current_catalog_entry` (moved, assertions unchanged) |
| picker_state.rs | `model_catalog_includes_the_current_configured_model` | PORT | `realm/components/picker/tests/modal.rs::the_models_start_on_the_model_in_force_and_enter_sends_it_unchanged` (new); `realm/slash/catalog.rs::current_model_is_included_when_missing_from_defaults` |
| picker_state.rs | `opening_command_picker_updates_model_state_and_redraws` | DELETE | `realm/components/picker/tests/commands.rs::a_request_with_no_slash_in_the_draft_writes_one` |
| picker_state.rs | `opening_help_picker_updates_model_state_and_redraws` | DELETE | `realm/components/picker/tests/modal.rs::help_closes_on_q_or_question_mark_and_has_nothing_to_filter` |
| file_reference.rs | `typed_and_pasted_agent_mentions_submit_the_same_unnormalized_text` | DELETE | `realm/components/composer/tests/submission.rs::plain_enter_sends_the_draft_to_the_agent_and_keeps_it_until_it_is_accepted`; `realm/components/picker/tests/files.rs::the_query_is_what_follows_the_at_in_the_draft` (the Picker leaves the draft alone); `agent/file_reference.rs` tests for `parse_file_references_with_catalog` |
| file_reference.rs | `typed_and_pasted_agent_mentions_select_without_launching` | PORT | `realm/components/picker/tests/files.rs::enter_on_an_agent_row_writes_the_mention_and_launches_nothing` (new) |
| file_reference.rs | `selecting_file_reference_replaces_active_token_without_submitting` | KEEP | Runtime wiring: a Picker selection writes the Composer Store and the Composer takes the keyboard back with its blink restarted (the draft, cursor and no-submit halves are at `realm/components/picker/tests/files.rs::enter_replaces_the_token_up_to_the_cursor_with_the_reference_and_closes`) |
| file_reference.rs | `selecting_file_reference_replaces_complete_multi_word_query` | DELETE | `realm/components/picker/tests/files.rs::enter_replaces_the_token_up_to_the_cursor_with_the_reference_and_closes` |
| file_reference.rs | `selecting_file_reference_quotes_whitespace_paths` | DELETE | `realm/components/picker/tests/files.rs::a_path_with_a_terminator_is_quoted` |
| file_reference.rs | `closing_file_reference_picker_without_selection_leaves_query_unchanged` | DELETE | `realm/components/picker/tests/files.rs::enter_on_the_loading_row_or_no_match_closes_without_inserting`; `realm/components/picker/tests/files.rs::closing_cancels_the_search_and_a_late_result_is_dropped` |
| file_reference.rs | `closing_picker_clears_picker_state_and_redraws` | DELETE | `realm/components/picker/tests/commands.rs::escape_puts_the_draft_back_with_the_cursor_at_the_start_and_sends_nothing`; `realm/components/picker/tests/commands.rs::a_close_requested_elsewhere_restores_the_draft` |
| file_reference.rs | `picker_state_changes_do_not_affect_projection_state` | KEEP | Runtime wiring: opening and closing the Picker leaves the Stream Section's committed lines and live text alone |
| builtin_commands.rs | `builtin_submissions_open_pickers_only_after_the_agent_accepts` | KEEP | Runtime wiring: a typed built-in is awaited, then the accepted outcome opens the panel in the Picker and clears the draft |
| builtin_commands.rs | `clear_acceptance_clears_the_draft_without_a_new_session_command` | DELETE | `realm/steps/apply_tests.rs::accepting_clear_clears_the_draft_and_sends_no_command` (new; also asserts the summary stays Idle); `realm/steps/apply_tests.rs::an_accepted_turn_clears_the_unchanged_draft_once_and_records_history` (acceptance clears; `finish_accepted` sends nothing for `NewSession`) |
| builtin_commands.rs | `quit_and_exit_end_the_ui_only_after_exit_is_accepted` | DELETE | `realm/steps/apply_tests.rs::a_builtin_outcome_opens_a_picker_the_permissions_panel_or_quits`; `realm/submit.rs::quit_is_the_agents_to_accept_while_it_is_connected` (new) |
| builtin_commands.rs | `failed_submission_keeps_the_text_unlocks_and_shows_the_error` | DELETE | `realm/steps/apply_tests.rs::a_rejected_submission_shows_the_failure_and_keeps_the_draft`; `realm/components/composer/tests/submission.rs::the_composer_is_locked_exactly_while_a_submission_is_awaiting` |
| builtin_commands.rs | `results_for_other_submissions_change_nothing` | DELETE | `store/agent/submission.rs::a_settled_submission_clears_the_wait_only_for_its_id` |
| skill_commands.rs | `skill_picker_inserts_without_submitting_and_shows_hints_and_diagnostics` | PORT | `realm/components/picker/tests/commands.rs::enter_on_a_skill_writes_it_into_the_draft_with_its_hint_and_closes` (insert, hint, no submit); `realm/slash/catalog.rs::invocable_skills_follow_the_built_ins_with_their_hint_and_a_broken_or_hidden_one_is_left_out` (new, rows); `views/banner.rs::a_skill_that_failed_to_load_is_named_in_the_banner` (new, diagnostics) |
| skill_commands.rs | `skill_submissions_are_sent_raw_for_the_agent_to_resolve` | DELETE | `store/agent/submission.rs::submit_sends_the_command_and_records_the_wait`; `realm/submit.rs::the_text_is_sent_unchanged_and_awaits_the_answer` (new) |
| input_edge_cases.rs | `ctrl_c_under_an_approval_overlay_neither_arms_nor_quits` | DELETE | `realm/interrupt/tests.rs::the_interrupt_order_is_prompt_then_work_then_draft_then_exit` ("a prompt on screen never arms the exit"); `realm/components/permission_prompt/tests.rs::escape_and_ctrl_c_cancel_the_root_turn_of_a_drawn_approval` |
| input_edge_cases.rs | `an_accepted_picker_builtin_does_not_open_over_a_question_that_arrived_meanwhile` | DELETE | `realm/steps/apply_tests.rs::a_builtin_does_not_open_over_a_prompt_that_arrived_meanwhile` |
| input_edge_cases.rs | `quit_exits_locally_when_the_command_channel_is_closed` | PORT | `realm/submit.rs::quit_quits_locally_when_the_channel_is_closed_or_the_agent_is_gone` (new) |
| input_edge_cases.rs | `quit_exits_locally_once_the_agent_has_disconnected` | PORT | `realm/steps/apply_tests.rs::the_agent_going_away_quits_on_an_empty_draft_or_a_quit_and_shows_the_error_on_any_other`; `realm/submit.rs::quit_quits_locally_when_the_channel_is_closed_or_the_agent_is_gone` (both new) |
| input_edge_cases.rs | `a_disconnect_with_quit_still_in_the_composer_exits` | PORT | `realm/steps/apply_tests.rs::the_agent_going_away_quits_on_an_empty_draft_or_a_quit_and_shows_the_error_on_any_other` (new, `/quit` case) |
| input_edge_cases.rs | `recalling_a_multi_line_entry_moves_inside_it_before_going_older` | DELETE | `realm/components/composer/tests/history_intents.rs::up_in_a_multi_line_draft_moves_before_recalling_an_older_entry` |
| input_edge_cases.rs | `down_inside_a_recalled_multi_line_entry_reaches_the_newer_one_from_its_last_line` | DELETE | `realm/components/composer/tests/history_intents.rs::down_on_the_last_line_of_a_recalled_entry_recalls_the_newer_one`; `realm/components/composer/tests/history_intents.rs::down_in_a_multi_line_draft_moves_before_recalling_a_newer_entry` |
| input_edge_cases.rs | `a_paste_while_the_command_picker_is_open_does_not_change_the_draft` | DELETE | `realm/components/composer/tests/line_editing.rs::active_non_file_picker_ignores_paste_and_modified_enter`; `realm/components/composer/tests/pickers.rs::the_command_picker_ignores_other_keys_paste_and_modified_enter` |
| submission.rs | `restoration_waits_for_acceptance_and_deduplicates_delivery` | DELETE | `realm/steps/apply_tests.rs::restorations_wait_while_a_submission_awaits_and_land_after_it_settles`; `realm/steps/apply_tests.rs::restored_turns_land_ahead_of_the_draft_and_are_acknowledged_once` |
| submission.rs | `failed_submission_preserves_draft_before_buffered_restoration` | PORT | `realm/steps/apply_tests.rs::a_restoration_held_while_a_submission_awaits_lands_ahead_of_the_draft_when_it_fails` (new) |
| submission.rs | `materializing_after_provider_error_still_cancels_and_preserves_draft` | PORT | `realm/interrupt/tests.rs::preparation_still_reading_files_after_a_provider_error_is_work_to_cancel` (new); `views/activity.rs::the_row_says_what_the_turn_is_doing` (new Error + materializing case); `realm/interrupt/tests.rs::carrying_out_a_cancel_sends_it_holds_the_interruption_and_disarms_the_exit` |
| submission.rs | `submission_waits_for_matching_acceptance` | DELETE | `store/agent/submission.rs::a_settled_submission_clears_the_wait_only_for_its_id`; `realm/components/composer/tests/submission.rs::the_composer_is_locked_exactly_while_a_submission_is_awaiting` |
| submission.rs | `submit_composer_sends_raw_text` | DELETE | `store/agent/submission.rs::submit_sends_the_command_and_records_the_wait`; `views/activity.rs::the_row_says_what_the_turn_is_doing` (awaiting shows `working...`) |
| submission.rs | `submit_composer_preserves_input_and_surfaces_error_when_agent_channel_is_closed` | PORT | `realm/submit.rs::a_closed_channel_sends_nothing_awaits_nothing_and_says_so` (new); `store/agent/submission.rs::submit_to_a_gone_agent_awaits_nothing` |
| submission.rs | `accepted_submit_clears_and_refocuses_composer` | DELETE | `realm/steps/apply_tests.rs::an_accepted_turn_clears_the_unchanged_draft_once_and_records_history` (asserts refocus); `realm/components/composer/tests/submission.rs::an_outside_write_keeps_the_keyboard` |
| submission.rs | `interrupt_sends_cancel_when_work_is_active` | DELETE | `realm/interrupt/tests.rs::carrying_out_a_cancel_sends_it_holds_the_interruption_and_disarms_the_exit` |
| submission.rs | `interrupt_sends_cancel_when_waiting_for_tool_response` | DELETE | `realm/interrupt/tests.rs::the_interrupt_order_is_prompt_then_work_then_draft_then_exit` (a still-open assistant turn is active work) |
| submission.rs | `interrupt_idle_empty_prompts_then_quits_on_second_press` | DELETE | `realm/interrupt/tests.rs::the_interrupt_order_is_prompt_then_work_then_draft_then_exit`; `realm/interrupt/tests.rs::carrying_out_the_draft_and_exit_steps`; `realm/components/mode_line.rs::the_row_shows_the_mode_or_the_exit_prompt` |
| submission.rs | `a_ready_turn_retained_after_a_provider_failure_does_not_block_exit` | PORT | `realm/interrupt/tests.rs::a_ready_turn_kept_after_a_provider_error_does_not_block_the_exit` (new) |
| submission.rs | `interrupt_idle_non_empty_composer_clears_text` | DELETE | `realm/components/composer/tests/submission.rs::control_c_clears_the_draft`; `realm/interrupt/tests.rs::the_interrupt_order_is_prompt_then_work_then_draft_then_exit` |

### Counts

| file | before | after (kept) | deleted | ported |
|---|---|---|---|---|
| file_picker.rs | 19 | 0 | 18 | 1 |
| command_picker.rs | 15 | 2 | 12 | 1 |
| composer_history.rs | 14 | 2 | 9 | 3 |
| model_theme_picker.rs | 11 | 3 | 2 | 6 |
| provider_picker.rs | 8 | 0 | 5 | 3 |
| mode_picker.rs | 5 | 0 | 5 | 0 |
| picker_state.rs | 5 | 0 | 3 | 2 |
| file_reference.rs | 8 | 2 | 5 | 1 |
| builtin_commands.rs | 5 | 1 | 4 | 0 |
| skill_commands.rs | 2 | 0 | 1 | 1 |
| input_edge_cases.rs | 8 | 0 | 5 | 3 |
| submission.rs | 12 | 0 | 8 | 4 |
| **total** | 112 | 10 | 77 | 25 |

Files with no kept test were removed from `run/tests.rs`: file_picker, provider_picker, mode_picker, picker_state, skill_commands, input_edge_cases, submission.

### Notes on doubtful calls

- `command_picker_runs_a_builtin_at_once_and_the_agent_opens_its_modal` (DELETE): its Runtime path is also driven by the kept `builtin_submissions_open_pickers_only_after_the_agent_accepts`; the `/model` and `/theme` rows themselves are not asserted below, only `/help` (`enter_on_a_built_in_submits_it_alone_and_leaves_the_users_draft`) and the step outcome for `Themes`.
- The Models and Modes titles (`every_modal_is_titled_and_hides_the_composer`) stay at the Runtime because the Composer hide is cross-component; the Component draw test only asserts the Themes title.
- `a_reference_in_a_multi_line_draft_leaves_the_cursor_after_it` is PORT: the Picker writes the text and cursor (picker tests), the Composer places the cursor on the right line (new composer test); no single test spans both.
- `typed_and_pasted_agent_mentions_submit_the_same_unnormalized_text` is DELETE on the strength of the Composer submit test, the Picker leaving the draft alone and the agent-layer parser tests; no single test spans typing `@` then submitting.
- `the_down_key_on_an_empty_draft_opens_the_agents_picker_over_real_children` and the focus test are KEEP although each half is covered below, because they assert Screen focus (`Id::Picker`).

## Group 2

Files: permissions_panel, prompt_panel, prompt_rejection, approval_queue, question_panel, shell_approval, interrupt_hold, child_inspector, agent_events, agent_blocks, agent_viewport, todo_checklist.

| file | test | verdict | covering or new test |
|---|---|---|---|
| permissions_panel.rs | `a_question_over_an_open_permissions_panel_is_one_screen` | KEEP | Asserts the Question has focus (`Id::Question`) and both draw; the Screen rule is `store/screen.rs::a_question_over_an_open_permissions_panel_is_one_screen` |
| permissions_panel.rs | `config_opens_the_config_prompt_in_the_band` | KEEP | Runtime wiring: `/config` outcome to Config Prompt focus and draw |
| permissions_panel.rs | `a_question_pre_empts_the_config_prompt_and_it_returns_with_its_state` | KEEP | Focus handed between two prompts, Config state kept |
| permissions_panel.rs | `an_approval_arriving_while_config_is_open_takes_the_band_and_config_returns_after_it` | KEEP | Focus handed between two prompts; `store/screen.rs::the_shown_prompt_is_what_waits_then_config` covers only the table |
| permissions_panel.rs | `escape_on_the_config_form_closes_the_prompt` | KEEP | Focus returns to the Composer after the Config Prompt closes |
| permissions_panel.rs | `keys_batched_behind_a_closing_permissions_key_follow_it_into_the_composer` | KEEP | Event batching across two components |
| permissions_panel.rs | `a_permissions_key_that_sends_no_message_still_shows_on_screen` | KEEP | A key that sends no message still redraws: frame wiring |
| permissions_panel.rs | `an_esc_after_the_permissions_panel_closed_reaches_the_composer` | KEEP | Key routing after the panel closes |
| permissions_panel.rs | `the_selected_permission_row_stays_visible_after_a_resize` | KEEP | Terminal height reaches the panel through the layout |
| permissions_panel.rs | `a_redraw_does_not_reset_the_permissions_scroll` | KEEP | Scroll state across frames at the layout height |
| permissions_panel.rs | `shrinking_then_growing_the_session_rules_does_not_move_the_permission_selection_back` | DELETE | `realm/components/permissions.rs::the_selection_does_not_jump_back_when_the_rules_shrink_then_grow`; `selection_is_clamped_when_rules_are_removed` |
| permissions_panel.rs | `control_modified_decision_keys_send_no_command` | DELETE | `realm/components/prompt/tests/key_handling.rs::control_chords_do_nothing`; `modified_enter_and_digits_do_nothing`; `an_unbound_printable_key_does_nothing` |
| permissions_panel.rs | `a_prompt_arriving_mid_draft_takes_the_keys_and_sends_no_composer_text` | KEEP | Keyboard handed from the Composer to a prompt |
| permissions_panel.rs | `remember_on_a_child_approval_is_one_command_scoped_to_the_child` | DELETE | `store/agent/prompts/tests.rs::decide_is_refused_for_a_call_of_a_session_that_is_not_the_head` (child decision is scoped to the child); `realm/components/permission_prompt/tests.rs::the_second_option_remembers_and_carries_the_note` |
| permissions_panel.rs | `rejected_command_approval_offers_no_remember` | DELETE | `realm/components/permission_prompt/tests.rs::the_remember_option_appears_only_when_the_call_offers_rules`; `the_last_option_denies_whether_or_not_rules_are_offered` |
| permissions_panel.rs | `permissions_command_opens_the_panel_with_startup_sources` | KEEP | Startup sources reach the panel through `/permissions` |
| permissions_panel.rs | `panel_refreshes_on_root_snapshot` | KEEP | Root publish reaches the panel; a child publish does not |
| permissions_panel.rs | `panel_add_and_remove_send_unscoped_root_commands` | DELETE | `realm/components/permissions.rs::add_and_remove_emit_root_commands` |
| permissions_panel.rs | `escape_closes_the_panel_and_returns_focus_to_the_composer` | KEEP | Focus returns to the Composer; the panel stays mounted |
| permissions_panel.rs | `an_approval_shows_over_the_permissions_panel_and_takes_its_keyboard` | KEEP | Prompt over a base page and back |
| permissions_panel.rs | `a_prompt_arriving_mid_rule_entry_takes_the_keys_and_the_entry_survives` | KEEP | Prompt takes the keys mid-entry; the panel keeps its state |
| permissions_panel.rs | `a_key_typed_through_over_the_permissions_page_is_dropped_not_given_to_the_rules` | KEEP | Key routing between a prompt and the page under it |
| permissions_panel.rs | `a_prompt_arriving_while_the_composer_is_idle_takes_the_keyboard_and_gives_it_back` | KEEP | Focus handed to a prompt and back |
| permissions_panel.rs | `permissions_panel_is_available_while_streaming` | KEEP | `/permissions` through the submission round trip while a turn streams |
| prompt_panel.rs | `a_question_call_shows_a_tab_per_question_and_sends_one_reply_when_all_are_answered` | DELETE | `realm/components/question_prompt/tests.rs::answering_the_last_tab_sends_one_reply_with_every_selection`; `model_options_and_none_of_the_above_are_numbered`; `tab_labels_are_the_header_without_a_number` |
| prompt_panel.rs | `a_refused_reply_reopens_the_question_and_shows_the_error` | DELETE | `realm/components/question_prompt/tests.rs::a_failure_reopens_the_prompt_with_the_error_and_keeps_the_drafts`; `store/agent/prompts/tests.rs::a_question_failure_in_the_session_clears_the_sent_mark_and_keeps_its_text` |
| prompt_panel.rs | `a_failed_question_reply_is_shown_once_across_many_frames_and_resubmitting_adds_no_second_error` | DELETE | `store/agent/prompts/tests.rs::a_prompt_failure_is_offered_once_by_pointer_and_again_when_it_is_replaced`; `realm/components/question_prompt/tests.rs::a_reply_that_fails_again_with_the_same_text_shows_it_again` |
| prompt_panel.rs | `the_prompt_keeps_its_rows_when_subagent_blocks_compete_for_them` | DELETE | `realm/layout.rs::the_prompt_is_placed_before_the_subagent_blocks_in_a_short_terminal`; `the_subagent_blocks_are_offered_half_of_what_the_prompt_leaves` |
| prompt_panel.rs | `a_command_that_does_not_fit_cannot_be_approved_without_scrolling_to_it` | KEEP | The layout height decides what the prompt shows and so whether it arms |
| prompt_panel.rs | `the_chip_counts_a_session_that_starts_waiting_behind_the_shown_one` | DELETE | `realm/components/permission_prompt/tests.rs::the_chip_counts_a_session_that_starts_waiting_behind_the_shown_one` (new; the count re-pushes the tabs); `realm/components/permission_prompt/tests.rs::the_chip_names_the_session_and_its_place_in_the_queue`; `store/agent/prompt_queue/tests.rs::children_wait_after_the_root` |
| prompt_panel.rs | `a_new_waiting_session_keeps_the_selection_and_note_on_the_shown_prompt` | DELETE | `realm/components/permission_prompt/tests.rs::a_new_waiting_session_keeps_the_selection_and_note_on_the_shown_prompt` (new; the re-push keeps tab, option and note); `realm/components/permission_prompt/tests.rs::a_republish_of_the_same_head_keeps_the_tab_and_the_arming`; `realm/components/prompt/tests/key_handling.rs::drafts_and_notes_survive_a_reconcile_for_surviving_keys`; `store/agent/prompts/tests.rs::the_head_is_the_session_that_waited_first_and_survives_a_republish` |
| prompt_panel.rs | `a_refused_reply_for_a_question_no_longer_shown_tells_the_user_and_keeps_its_answers` | PORT | `realm/steps/apply_tests.rs::a_question_reply_the_agent_did_not_apply_is_told_unless_that_question_is_the_one_shown` (new); answers kept: `realm/components/question_prompt/tests.rs::a_question_offered_again_repeats_the_reply_that_was_refused` |
| prompt_panel.rs | `a_call_waiting_behind_an_open_picker_does_not_take_its_keys` | KEEP | Key routing between a picker and a waiting prompt |
| prompt_panel.rs | `a_question_arriving_over_an_open_picker_closes_it_and_takes_the_keys` | KEEP | Focus and keys move from the Picker to the Question |
| prompt_panel.rs | `an_approval_arriving_over_an_open_picker_closes_it_and_takes_the_frame` | DELETE | `realm/steps/tests.rs::a_prompt_appearing_where_none_was_closes_the_picker`; `realm/steps/apply_tests.rs::a_prompt_appearing_closes_the_picker_once`; focus half is the kept `a_question_arriving_over_an_open_picker_closes_it_and_takes_the_keys` |
| prompt_panel.rs | `an_approval_arriving_over_the_command_picker_puts_the_users_draft_back` | KEEP | Step closes the Picker component, which gives the draft back to the Composer |
| prompt_panel.rs | `a_prompt_over_a_draft_with_unread_rows_points_at_scrolling` | DELETE | `realm/components/prompt/tests/arming.rs::enter_is_inert_while_the_required_rows_are_cut_off` (asserts `read the rest`) |
| prompt_panel.rs | `a_small_terminal_gives_the_prompt_the_whole_frame_and_the_draft_returns_after_it` | KEEP | Composer hidden by the layout and drawn again after the prompt |
| prompt_panel.rs | `a_squeezed_question_fills_the_frame` | KEEP | Runtime wiring: the decision is `store/screen.rs::a_prompt_over_the_root_fills_a_squeezed_frame`, but only the App view's `prompt_fills_frame` branch (`realm/app.rs`) draws the prompt alone with no Status Bar or Mode Line; no lower layer draws the App view. Restored from cedc251; also asserts the prompt is drawn once, so skipping the early return fails it |
| prompt_panel.rs | `esc_on_a_child_prompt_denies_the_calls_still_open_after_one_was_approved` | DELETE | `realm/prompts.rs::a_root_prompt_cancels_the_root_turn_and_a_child_prompt_denies_its_open_calls` (an open call is denied, a sent one is not); `realm/interrupt/tests.rs::carrying_out_a_child_approval_denies_its_open_calls_only_and_never_cancels` (new) |
| prompt_panel.rs | `a_picker_opened_by_a_message_queued_behind_the_prompt_does_not_appear_under_it` | KEEP | Frame-step ordering: a queued picker request versus a prompt |
| prompt_panel.rs | `escape_before_the_prompt_was_drawn_is_the_composers_interrupt` | DELETE | `realm/prompts.rs::an_undrawn_prompt_leaves_the_interrupt_to_the_composer`; `realm/components/permission_prompt/tests.rs::an_interrupt_before_the_approval_was_drawn_is_the_composers_cancel_of_the_work` |
| prompt_panel.rs | `the_first_frame_after_a_prompt_arrives_reserves_and_draws_no_picker_before_the_picker_ticks` | KEEP | Frame-step ordering between the prompt arrival and the Picker's tick |
| prompt_rejection.rs | `a_second_esc_on_a_child_prompt_sends_no_command_and_does_not_cancel_the_root_turn` | DELETE | `realm/prompts.rs::a_child_whose_decisions_are_all_on_their_way_swallows_a_repeated_interrupt`; `realm/interrupt/tests.rs::carrying_out_a_child_approval_denies_its_open_calls_only_and_never_cancels` (new; second press sends nothing) |
| prompt_rejection.rs | `a_rejection_reopens_only_its_own_session_and_call` | DELETE | `store/agent/prompt_queue/tests.rs::a_rejection_reopens_only_its_own_id`; `store/agent/prompts/tests.rs::a_child_failure_is_offered_and_the_roots_entry_wins_for_the_same_prompt` |
| prompt_rejection.rs | `a_plain_error_leaves_a_sent_decision_sent` | PORT | `store/agent/prompts/tests.rs::a_plain_error_in_the_session_leaves_a_sent_decision_sent` (new) |
| prompt_rejection.rs | `a_snapshot_that_does_not_change_the_head_keeps_the_scroll` | DELETE | `realm/components/permission_prompt/tests.rs::a_republish_of_the_same_head_keeps_the_scroll` |
| prompt_rejection.rs | `a_rejected_decision_on_a_decided_call_tells_the_user` | PORT | `realm/steps/apply_tests.rs::a_decision_the_agent_did_not_apply_tells_the_user_why_once` (new; every rejection wording) |
| prompt_rejection.rs | `a_new_session_forgets_sent_decisions_and_the_queue_order` | DELETE | `store/agent/prompts/tests.rs::a_new_session_forgets_the_queue_and_the_sent_marks` |
| prompt_rejection.rs | `a_prompt_over_an_empty_composer_takes_focus_and_enter_commits_once` | DELETE | `realm/components/permission_prompt/tests.rs::a_sent_call_cannot_be_decided_again`; `the_first_option_approves_the_call`; focus: the kept `a_prompt_arriving_while_the_composer_is_idle_takes_the_keyboard_and_gives_it_back` |
| prompt_rejection.rs | `approving_through_the_panel_starts_the_call` | DELETE | `store/agent/prompts/tests.rs::a_sent_mark_goes_when_the_session_stops_listing_the_call`; `realm/components/permission_prompt/tests.rs::a_sent_call_cannot_be_decided_again` (now also asserts the tab says `Sent; waiting for the agent.`, the status the `approval_queue.rs` originals checked); focus back to the Composer: the kept idle-composer test |
| prompt_rejection.rs | `a_prompt_replaces_the_composer_and_the_draft_returns_after_it` | KEEP | Composer hidden by the prompt, status bar follows, draft returns |
| prompt_rejection.rs | `keys_answer_a_prompt_over_a_draft_and_the_draft_is_still_there_after` | DELETE | The kept `a_prompt_replaces_the_composer_and_the_draft_returns_after_it` and `a_prompt_arriving_mid_draft_takes_the_keys_and_sends_no_composer_text`; `permission_prompt/tests.rs::an_armed_digit_commits_that_option` |
| prompt_rejection.rs | `esc_on_a_child_prompt_over_a_draft_denies_its_call_and_keeps_the_draft` | DELETE | `realm/prompts.rs::a_root_prompt_cancels_the_root_turn_and_a_child_prompt_denies_its_open_calls`; draft kept: the kept mid-draft test |
| prompt_rejection.rs | `esc_on_a_root_prompt_over_a_draft_cancels_the_turn_and_keeps_the_draft` | DELETE | `realm/interrupt/tests.rs::carrying_out_a_drawn_approval_cancels_the_root_session`; draft kept: the kept mid-draft test |
| prompt_rejection.rs | `a_prompt_over_the_inspector_is_visible_and_answerable` | KEEP | A prompt over the Inspector takes the keys and answers |
| approval_queue.rs | `attributed_approvals_queue_route_and_restore_focus` | KEEP | Queue order, routed commands and focus across a child approval and Ctrl-C |
| approval_queue.rs | `interrupt_on_child_approval_while_viewing_root_denies_all_without_cancelling` | PORT | `realm/interrupt/tests.rs::carrying_out_a_child_approval_denies_its_open_calls_only_and_never_cancels` (new); `realm/prompts.rs::a_root_prompt_cancels_the_root_turn_and_a_child_prompt_denies_its_open_calls` |
| approval_queue.rs | `a_child_error_offers_the_rejected_decision_again` | DELETE | `store/agent/prompts/tests.rs::a_child_failure_is_offered_and_the_roots_entry_wins_for_the_same_prompt` |
| approval_queue.rs | `a_root_rejection_offers_the_call_again` | DELETE | `store/agent/prompts/tests.rs::a_sent_decision_hides_the_call_at_once_and_a_rejection_reopens_it` |
| approval_queue.rs | `a_rejected_decision_reopens_the_prompt_exactly_once_across_many_frames` | DELETE | `store/agent/prompts/tests.rs::a_prompt_failure_is_offered_once_by_pointer_and_again_when_it_is_replaced`; `a_prompt_failure_that_leaves_and_returns_is_offered_again` |
| approval_queue.rs | `a_childs_refused_decision_reopens_its_prompt` | DELETE | `store/agent/prompt_queue/tests.rs::a_rejection_reopens_only_its_own_id`; `store/agent/prompts/tests.rs::a_child_failure_is_offered_and_the_roots_entry_wins_for_the_same_prompt` |
| approval_queue.rs | `root_approval_queues_behind_a_displayed_child_without_misrouting` | DELETE | `store/agent/prompts/tests.rs::the_head_is_the_session_that_waited_first_and_survives_a_republish`; `decide_is_refused_for_a_call_of_a_session_that_is_not_the_head` |
| approval_queue.rs | `two_keys_handled_in_one_batch_decide_only_one_call` | DELETE | `realm/components/permission_prompt/tests.rs::a_commit_moves_on_to_the_next_call_and_waits_until_it_is_drawn` |
| approval_queue.rs | `a_second_enter_a_frame_after_the_first_decides_nothing_until_the_dwell_passes` | DELETE | `realm/components/prompt/tests/arming.rs::a_commit_that_advances_to_the_next_tab_restarts_the_dwell`; `enter_waits_out_the_dwell_after_the_tab_is_first_drawn` |
| approval_queue.rs | `the_poll_takes_one_event_per_tick_whether_or_not_a_prompt_is_on_screen` | KEEP | Asserts the Runtime's poll strategy |
| approval_queue.rs | `an_inspector_whose_child_is_gone_derives_to_the_root` | KEEP | Focus returns to the Composer and the Inspector stops drawing; the Screen rule is `store/screen.rs::an_inspector_whose_child_is_not_listed_is_the_root` |
| approval_queue.rs | `a_question_declined_after_the_agent_is_gone_hides_the_queue_so_ctrl_c_reaches_exit` | DELETE | `realm/interrupt/tests.rs::a_question_declined_after_the_agent_is_gone_stays_hidden_and_ctrl_c_reaches_exit`; `store/agent/prompts/tests.rs::declining_with_the_agent_gone_hides_every_waiting_session_until_a_new_session` |
| question_panel.rs | `root_question_is_visible_during_child_inspection_and_restores_focus` | KEEP | Question over the Inspector, focus back to it |
| question_panel.rs | `a_question_over_a_draft_takes_the_keyboard_and_gives_it_back` | KEEP | Question over a draft and the full checklist; approvals ahead of it; focus back |
| question_panel.rs | `question_focus_survives_delayed_composer_acknowledgment` | KEEP | Focus after a late submission acceptance |
| question_panel.rs | `question_submission_is_correlated_locked_and_retained_on_failure` | DELETE | `realm/components/question_prompt/tests.rs::answering_the_last_tab_sends_one_reply_with_every_selection`; `nothing_is_sent_while_the_reply_is_in_flight`; `a_failure_reopens_the_prompt_with_the_error_and_keeps_the_drafts`; `a_question_offered_again_repeats_the_reply_that_was_refused`; `a_republish_of_the_same_question_keeps_the_tab_and_the_drafts` |
| question_panel.rs | `question_disconnect_keeps_the_question_without_success_or_quit` | KEEP | end-to-end disconnect → decline → Ctrl-C exit; lower halves: `realm/components/question_prompt/tests.rs::a_decline_that_cannot_reach_the_agent_hides_the_question_and_shows_the_error_summary`; `escape_leaves_the_note_editor_before_it_interrupts` (prompt tests); `realm/interrupt/tests.rs::a_question_declined_after_the_agent_is_gone_stays_hidden_and_ctrl_c_reaches_exit`; `realm/steps/apply_tests.rs::the_agent_going_away_quits_on_an_empty_draft_or_a_quit_and_shows_the_error_on_any_other` |
| question_panel.rs | `session_render_cache_survives_height_only_changes_and_updates_on_new_content` | KEEP | The Runtime feeds width, theme, phase and the clock to the Stream Section; the rule itself is `views/stream_section.rs::sync_replans_only_when_width_theme_tick_or_session_change` |
| question_panel.rs | `question_disconnect_unlocks_pending_reply_for_local_ctrl_c_dismissal` | DELETE | `store/agent/prompts/tests.rs::a_declined_reply_that_fails_to_send_hides_the_question_and_says_why`; `realm/components/question_prompt/tests.rs::ctrl_c_declines_like_escape` |
| question_panel.rs | `question_panel_stays_shown_during_resizing_and_updates` | KEEP | Layout and resize with a question on screen and snapshots arriving |
| question_panel.rs | `question_replacement_session_rejects_obsolete_events` | PORT | `store/agent/prompts/tests.rs::a_failure_for_a_question_of_another_session_changes_nothing_here` (new); `realm/components/question_prompt/tests.rs::a_new_root_session_drops_the_drafts_of_the_one_before_it` |
| question_panel.rs | `question_command_disconnect_and_dismissal_never_send_cancel` | DELETE | `realm/components/question_prompt/tests.rs::escape_declines_the_whole_call`; `a_reply_that_cannot_reach_the_agent_is_offered_again_with_its_error`; `realm/prompts.rs::a_question_on_screen_is_not_interrupted` |
| shell_approval.rs | `shell_approval_replaces_composer_and_sends_only_approval_commands` | KEEP | Composer Enter while an approval has the keys; only approval commands reach the Agent |
| shell_approval.rs | `shell_approval_surface_renders_agent_context_without_the_startup_warning` | PORT | `realm/components/permission_prompt/tests.rs::the_body_shows_the_calls_timeout_workspace_and_shell_but_no_startup_warning` (new) |
| interrupt_hold.rs | `an_interrupt_survives_an_unrelated_child_publish` | DELETE | `store/turn.rs::each_turn_input_slice_lapses_an_override_and_nothing_else_does`; `realm/steps/tests.rs::a_child_publish_moves_the_children_but_not_the_turn_inputs` |
| interrupt_hold.rs | `a_delta_published_while_the_agent_drains_a_cancelled_stream_keeps_interrupted` | DELETE | `realm/steps/apply_tests.rs::the_interrupted_hold_is_released_once_the_cancelled_turn_settles`; `views/activity.rs::the_row_says_what_the_turn_is_doing` |
| interrupt_hold.rs | `a_steering_turn_coalesced_with_the_cancel_shows_the_spinner` | PORT | `realm/steps/apply_tests.rs::a_steering_turn_coalesced_with_the_cancel_shows_work_once_the_cancelled_turn_settles` (new) |
| interrupt_hold.rs | `the_hold_read_through_the_ui_store_wins_over_an_active_turn_but_not_over_an_error` | DELETE | `store/turn.rs::an_error_beats_the_notice_which_beats_the_hold_which_beats_the_session` |
| interrupt_hold.rs | `the_hold_follows_the_open_assistant_turn_not_the_turn_index` | PORT | `realm/steps/apply_tests.rs::the_hold_follows_the_open_assistant_turn_not_the_turn_index` (new) |
| interrupt_hold.rs | `a_steering_reply_already_streaming_after_the_cancel_shows_the_spinner` | PORT | `realm/steps/apply_tests.rs::a_steering_reply_already_streaming_after_the_cancel_shows_work` (new) |
| interrupt_hold.rs | `a_stale_view_of_the_cancel_still_releases_for_the_steering_turn` | PORT | `realm/steps/apply_tests.rs::a_stale_view_of_the_cancel_still_releases_for_the_steering_turn` (new) |
| interrupt_hold.rs | `a_session_that_reports_the_interruption_releases_the_override` | PORT | `realm/steps/apply_tests.rs::a_session_that_reports_the_interruption_releases_the_override_for_later_work` (new) |
| interrupt_hold.rs | `a_published_error_survives_a_publish_that_appends_a_turn` | PORT | `realm/steps/apply_tests.rs::a_published_error_or_failure_notice_survives_a_publish_that_appends_a_turn` (new) |
| interrupt_hold.rs | `a_preparation_failure_notice_survives_a_turn_append` | PORT | `realm/steps/apply_tests.rs::a_published_error_or_failure_notice_survives_a_publish_that_appends_a_turn` (new) |
| interrupt_hold.rs | `live_error_wins_over_a_preparation_failure_arriving_in_the_same_publish` | PORT | `realm/steps/apply_tests.rs::a_live_error_wins_over_a_preparation_failure_from_the_same_publish_or_from_a_child` (new) |
| interrupt_hold.rs | `live_error_still_shows_when_a_child_publishes_a_preparation_failure` | PORT | `realm/steps/apply_tests.rs::a_live_error_wins_over_a_preparation_failure_from_the_same_publish_or_from_a_child` (new) |
| interrupt_hold.rs | `the_git_probe_is_requested_once_when_work_ends_even_after_an_interrupt` | KEEP | The frame's git step reads the interrupt hold and the Session; a real probe worker |
| interrupt_hold.rs | `a_steering_reply_ending_after_the_hold_releases_probes_git_again` | KEEP | The frame's git step reads the interrupt hold and the Session; a real probe worker |
| child_inspector.rs | `child_inspector_terminal_siblings_scroll_and_approval_restore_view` | KEEP | Picker, Inspector, prompt and Composer draft across siblings, paging, an approval and a resize |
| child_inspector.rs | `child_inspector_root_transition_restores_composer_without_history_leak` | KEEP | A new root Session closes the Inspector and returns focus; nothing recommitted |
| child_inspector.rs | `the_inspector_follows_a_child_publish_and_ignores_a_root_only_publish` | PORT | `realm/components/inspector.rs::a_child_publish_updates_the_transcript_but_a_root_only_publish_does_not` (new) |
| child_inspector.rs | `inspector_end_then_up_moves_exactly_one_line` | PORT | `realm/components/inspector.rs::end_then_up_moves_exactly_one_line_even_in_one_wake` (new) |
| child_inspector.rs | `inspector_end_and_up_in_one_wake_still_moves_exactly_one_line` | PORT | `realm/components/inspector.rs::end_then_up_moves_exactly_one_line_even_in_one_wake` (new) |
| child_inspector.rs | `inspector_end_before_the_first_draw_lands_at_the_bottom` | PORT | `realm/components/inspector.rs::end_before_the_first_draw_lands_at_the_bottom` and `end_after_a_sibling_key_in_one_batch_reaches_the_siblings_bottom` (new) |
| child_inspector.rs | `a_wake_with_an_inspector_scroll_and_a_resize_draws_exactly_once` | KEEP | Counts terminal draws for one wake: the frame loop |
| child_inspector.rs | `reopening_the_inspector_starts_at_the_top` | DELETE | `realm/components/inspector.rs::closing_and_opening_the_same_child_again_starts_the_scroll_afresh` |
| child_inspector.rs | `the_inspector_at_the_end_does_not_follow_a_growing_transcript` | PORT | `realm/components/inspector.rs::a_transcript_scrolled_to_the_end_does_not_follow_the_child_as_it_grows` (new) |
| child_inspector.rs | `shrinking_the_terminal_after_end_keeps_the_first_row` | PORT | `realm/components/inspector.rs::the_scroll_is_a_row_that_a_resize_keeps_consistent_with_the_drawn_frame` (new) |
| child_inspector.rs | `down_past_the_bottom_then_up_in_one_wake_moves_exactly_one_line` | PORT | `realm/components/inspector.rs::end_then_up_moves_exactly_one_line_even_in_one_wake` (new) |
| child_inspector.rs | `end_after_a_sibling_key_in_one_batch_still_reaches_the_bottom` | PORT | `realm/components/inspector.rs::end_after_a_sibling_key_in_one_batch_reaches_the_siblings_bottom` (new) |
| child_inspector.rs | `a_sibling_key_opens_the_sibling_at_its_top_not_the_scroll_of_the_last_child` | DELETE | `realm/components/inspector.rs::a_sibling_key_and_opening_start_the_scroll_afresh` |
| child_inspector.rs | `a_sibling_key_in_the_same_batch_as_paging_opens_the_sibling_at_its_top` | DELETE | `realm/components/inspector.rs::a_sibling_key_and_opening_start_the_scroll_afresh` (a sibling key resets the scroll state its next key acts on) |
| child_inspector.rs | `inspector_scroll_stays_consistent_with_the_drawn_frame_after_a_resize` | PORT | `realm/components/inspector.rs::the_scroll_is_a_row_that_a_resize_keeps_consistent_with_the_drawn_frame` (new) |
| child_inspector.rs | `child_inspector_renders_owned_live_tool_progress` | DELETE | `views/tool_progress.rs::a_non_shell_tool_shows_its_progress_text_in_the_root_a_child_block_and_the_inspector`; `realm/agents/tests.rs::render_cache_is_invalidated_by_a_new_session_version_and_by_tool_progress` |
| child_inspector.rs | `child_inspector_resize_does_not_recommit_existing_root_history` | KEEP | Scrollback commit with the Inspector open across a resize |
| agent_events.rs | `terminal_child_waits_for_durable_result_and_recovered_children_stay_out_of_viewport` | PORT | `views/agent_blocks.rs::each_outcome_names_itself_in_its_own_colour` (new; label and colour); `realm/agents/tests.rs::a_settling_snapshot_keeps_the_child_in_the_viewport_until_delivered`; `a_child_first_seen_already_settled_is_never_shown_as_undelivered`; `store/agent/children.rs::a_delivered_result_survives_root_compaction` |
| agent_events.rs | `viewport_shrinks_tails_before_headers_and_protects_controls_on_small_screens` | PORT | `views/agent_blocks.rs::short_screens_shrink_the_tails_before_the_headers_and_then_fold_the_headers` (new); the height loop: `realm/layout.rs::the_subagent_blocks_are_offered_half_of_what_the_prompt_leaves` |
| agent_events.rs | `running_agent_is_visible_and_pulses_while_root_idle` | KEEP | Clock, phase and theme reach the viewport block; the header colour comes from the definition and theme |
| agent_events.rs | `child_inspector_navigation_preserves_root_and_commits_once` | KEEP | Picker, Inspector and scrollback commits; Ctrl-C scoped to the viewed child |
| agent_events.rs | `attributed_child_snapshot_never_replaces_root` | DELETE | `store/agent/children.rs::a_session_without_delegation_or_listed_under_another_id_is_ignored`; `store/agent.rs::select_returns_the_latest_root` |
| agent_events.rs | `attributed_progress_and_errors_are_isolated_and_stale_events_ignored` | DELETE | `store/agent/children.rs::an_error_in_a_childs_session_updates_it_without_settling`; `tool_progress_for_a_running_tool_updates_the_child_without_settling`; `a_new_session_clears_the_children_and_restarts_launch_order`; `realm/steps/tests.rs::a_child_publish_moves_the_children_but_not_the_turn_inputs` |
| agent_events.rs | `child_errors_clear_on_next_advancing_snapshot_for_that_child` | PORT | `store/agent/children.rs::the_next_version_of_a_child_without_the_error_clears_it` (new) |
| agent_events.rs | `agents_sort_by_launch_order_not_uuid` | DELETE | `store/agent/children.rs::launch_order_is_stable_across_publishes`; `realm/agents/tests.rs::picker_items_orders_by_launch_and_reports_hidden_visible_status` |
| agent_events.rs | `empty_agents_picker_does_not_open` | DELETE | `realm/components/picker/tests/modal.rs::agents_without_children_open_nothing` |
| agent_blocks.rs | `agent_render_cache_reused_across_calls_and_invalidated_on_new_snapshot` | DELETE | `views/agent_blocks.rs::an_unchanged_child_keeps_its_projection_and_a_new_version_replaces_it` |
| agent_blocks.rs | `opening_and_closing_the_inspector_keeps_the_agent_blocks_projection` | KEEP | The Inspector's full-width projection must not invalidate the viewport block's cache |
| agent_blocks.rs | `agent_visibility_badges_and_completion_follow_events_without_runtime_commands` | KEEP | Picker hides a child, badges, pulse, scrollback commit once across resize and theme |
| agent_blocks.rs | `terminal_agent_outcome_remains_readable_with_long_labels_in_view_and_history` | KEEP | Viewport, Inspector and history at four widths |
| agent_viewport.rs | `root_approval_interrupt_sends_session_scoped_cancel` | DELETE | `realm/interrupt/tests.rs::carrying_out_a_drawn_approval_cancels_the_root_session` |
| agent_viewport.rs | `tool_progress_refreshes_the_childs_viewport_block` | DELETE | `views/tool_progress.rs::a_non_shell_tool_shows_its_progress_text_in_the_root_a_child_block_and_the_inspector`; `realm/agents/tests.rs::render_cache_is_invalidated_by_a_new_session_version_and_by_tool_progress` |
| agent_viewport.rs | `viewport_orders_children_by_launch_not_picker_state` | DELETE | `realm/agents/tests.rs::viewport_rows_orders_running_children_by_launch_and_skips_hidden` |
| agent_viewport.rs | `a_later_owner_waits_behind_the_first_and_advances_when_it_clears` | DELETE | `store/agent/prompts/tests.rs::the_head_is_the_session_that_waited_first_and_survives_a_republish` |
| agent_viewport.rs | `an_approval_prompt_surfaces_from_the_first_root_snapshot` | DELETE | `realm/components/permission_prompt/tests.rs::the_first_option_approves_the_call`; focus: the kept `a_prompt_arriving_while_the_composer_is_idle_takes_the_keyboard_and_gives_it_back` |
| todo_checklist.rs | `a_draw_after_an_applied_publish_shows_the_new_checklist_with_a_matching_layout` | KEEP | Frame step then layout then draw ordering |
| todo_checklist.rs | `a_publish_is_applied_by_the_frame_that_draws_so_layout_and_rows_show_the_new_checklist` | KEEP | The frame applies the publish before it measures and draws |
| todo_checklist.rs | `todo_identical_replacement_resets_scroll_once` | DELETE | `realm/components/todos.rs::a_todo_call_still_running_keeps_the_scroll`; `a_settled_todo_call_returns_the_scroll_to_the_top_once_even_when_the_todos_are_equal` (a continuation keeps the scroll) |
| todo_checklist.rs | `a_draw_clamps_the_checklist_scroll_itself_so_a_resize_back_does_not_drift` | DELETE | `realm/components/todos.rs::paging_up_after_the_terminal_grows_moves_a_full_page_from_the_shown_row` (the clamp is kept when shrinking back) |
| todo_checklist.rs | `one_draw_shows_a_resized_checklist_clamped_and_the_next_draw_changes_nothing` | KEEP | Counts terminal draws for one resized frame |
| todo_checklist.rs | `replaced_todos_reset_the_scroll_once_at_the_publish_not_at_the_draw` | DELETE | `realm/components/todos.rs::the_scroll_returns_to_the_top_when_the_todos_change_and_not_when_they_do_not`; `a_settled_todo_call_returns_the_scroll_to_the_top_once_even_when_the_todos_are_equal` |
| todo_checklist.rs | `page_todos_moves_exactly_one_page_at_the_height_drawn_including_after_a_resize` | DELETE | `realm/components/todos.rs::paging_moves_one_page_at_the_height_drawn`; `paging_up_after_the_terminal_grows_moves_a_full_page_from_the_shown_row` |
| todo_checklist.rs | `paging_does_nothing_while_the_expanded_checklist_has_no_rows` | DELETE | `realm/components/todos.rs::a_checklist_with_no_rows_ignores_paging` |
| todo_checklist.rs | `a_child_only_publish_leaves_the_todo_rows_unchanged` | DELETE | `realm/components/todos.rs::the_scroll_returns_to_the_top_when_the_todos_change_and_not_when_they_do_not` (a child publish leaves the root's todos untouched); `realm/steps/tests.rs::a_child_publish_moves_the_children_but_not_the_turn_inputs` |
| todo_checklist.rs | `todo_keys_keep_composer_focus_draft_and_cursor` | KEEP | Ctrl-T, PageDown, PageUp and typing through the Composer |
| todo_checklist.rs | `todo_view_resets_only_for_session_clear_approval_or_replacement` | KEEP | Approval collapse and ignored toggle, new Session, clear; only the first two are covered below (`realm/steps/tests.rs::a_question_never_collapses_the_checklist_but_an_approval_after_one_does`) |
| todo_checklist.rs | `toggling_the_checklist_pages_from_the_top_even_with_no_draw_between_toggles` | DELETE | `store/ui/tests.rs::a_top_zeroes_the_pages_before_it_and_a_page_needs_an_expanded_checklist`; `realm/components/todos.rs::toggling_resets_the_scroll_and_a_compact_checklist_ignores_paging` |
| todo_checklist.rs | `todo_picker_precedence_and_resize_preserve_usable_layout` | KEEP | Picker, Composer, checklist and layout over a resize sweep |
| todo_checklist.rs | `todo_full_paging_reaches_last_description_and_focus_view_is_compact` | DELETE | `realm/components/todos.rs::expanded_rows_scroll_by_page_and_a_scroll_past_the_end_shows_the_last_page`; `views/checklist.rs::focus_prioritizes_active_then_pending_then_done_and_reports_hidden_items` |

### Counts

| file | before | after (kept) | deleted | ported |
|---|---|---|---|---|
| permissions_panel.rs | 24 | 19 | 5 | 0 |
| prompt_panel.rs | 19 | 8 | 10 | 1 |
| prompt_rejection.rs | 13 | 2 | 9 | 2 |
| approval_queue.rs | 12 | 3 | 8 | 1 |
| question_panel.rs | 10 | 6 | 3 | 1 |
| shell_approval.rs | 2 | 1 | 0 | 1 |
| interrupt_hold.rs | 14 | 2 | 3 | 9 |
| child_inspector.rs | 17 | 4 | 4 | 9 |
| agent_events.rs | 9 | 2 | 4 | 3 |
| agent_blocks.rs | 4 | 3 | 1 | 0 |
| agent_viewport.rs | 5 | 0 | 5 | 0 |
| todo_checklist.rs | 14 | 6 | 8 | 0 |
| **total** | 143 | 56 | 60 | 27 |

agent_viewport.rs was removed from `run/tests.rs`. Ports are counted per Runtime test; several Runtime tests share one new test (the hold and inspector scroll cases), so 27 ported tests became 22 new tests: 2 in `store/agent/prompts/tests.rs`, 1 in `store/agent/children.rs`, 9 in `realm/steps/apply_tests.rs` (2 prompt-failure wording, 7 hold and shown-turn), 1 in `realm/interrupt/tests.rs`, 1 in `realm/components/permission_prompt/tests.rs`, 6 in `realm/components/inspector.rs`, 2 in `views/agent_blocks.rs`.

Helpers removed because nothing uses them now: `UiHarness::esc`, `fail_prompt`, `reject`, `picker` and `Runtime::prompt_rows` in `harness.rs`; the local helpers of the deleted tests.

### Notes on doubtful calls

- `a_question_pre_empts_the_config_prompt_and_it_returns_with_its_state`, `an_approval_arriving_while_config_is_open...` and `config_opens_the_config_prompt_in_the_band` are KEEP although `store/screen.rs` and `config_prompt/tests.rs` cover the rules: each asserts which component has the keyboard (`Id::Config`, `Id::Approval`, `Id::Question`).
- `a_command_that_does_not_fit_cannot_be_approved_without_scrolling_to_it` is KEEP: arming is covered at the prompt, but the height the prompt gets comes from the Runtime layout.
- `a_refused_reply_for_a_question_no_longer_shown...` is PORT: no test below asserted `apply_prompt_failures` (decision wordings, and a question's failure told only when it was not the one shown). The two new step tests close that gap and cover `prompt_rejection::a_rejected_decision_on_a_decided_call_tells_the_user` too.
- `a_failed_question_reply_is_shown_once_across_many_frames...` is DELETE on the strength of the store's pointer cursor and the prompt's "fails again with the same text" test; the new `a_decision_the_agent_did_not_apply_tells_the_user_why_once` also asserts a frame that sees the same failure again tells nothing.
- `question_disconnect_keeps_the_question_without_success_or_quit` is KEEP: no lower test spans disconnect, decline and Ctrl-C quit together.
- `session_render_cache_survives_height_only_changes...` sits in `question_panel.rs` by accident; it is KEEP as Runtime wiring of the Stream Section's inputs (width, theme, clock phase, height ignored).
- `interrupt_hold.rs` ports build the Interrupter's effect by hand in the step rig (`Rig::interrupt` dispatches the hold ordinal and writes Interrupted, as `Interrupter::cancel_work` does); `realm/interrupt/tests.rs::carrying_out_a_cancel_sends_it_holds_the_interruption_and_disarms_the_exit` pins that the Interrupter does so.
- The two git-probe tests stay because the step that probes is run by the frame with a real worker thread; there is no step-level test of it below.
- `todo_view_resets_only_for_session_clear_approval_or_replacement` is KEEP: replacement is covered by the todos component, approval collapse by `steps/tests.rs`, but the ignored toggle during an approval and the compact start of a new Session (a store reset) have no lower-layer test.
- `terminal_child_waits_for_durable_result...` is PORT for the label and colour only; its delivery, compaction and recovery halves are covered by `realm/agents/tests.rs` and `store/agent/children.rs`. `viewport_shrinks_tails...` loops the layout over 24 heights; that loop is dropped, the layout tests cover the half-the-room rule.
- Inspector ports draw the component directly (`Viewer` in `components/inspector.rs`), so they no longer prove the Runtime's one-draw-per-wake; the kept `a_wake_with_an_inspector_scroll_and_a_resize_draws_exactly_once` does.

## Group 3

Files: status_bar, publish_sync, published_state, mode_line, view_render, stream_replanning, stream_projection, scrollback, runtime_lifecycle, frame_tick, layout, footer_rows, short_terminal, live_tool_progress. `run/tests.rs` itself holds no tests, only shared helpers.

| file | test | verdict | covering or new test |
|---|---|---|---|
| status_bar.rs | `status_bar_starts_with_the_model_only` | DELETE | `realm/components/status_bar.rs::the_startup_model_shows_until_a_session_or_a_pending_model_has_one` |
| status_bar.rs | `git_snapshot_message_shows_branch_and_diff_in_the_status_bar` | DELETE | `realm/components/status_bar.rs::the_row_shows_the_model_and_git`; the message path is kept in `a_probe_result_is_applied_by_the_frame_tick_without_a_wake_event` |
| status_bar.rs | `a_later_failed_probe_keeps_the_previous_snapshot` | KEEP | Runtime wiring in `run/git.rs::git_probe_finished`; no lower test |
| status_bar.rs | `a_newer_snapshot_replaces_the_previous_one` | DELETE | `store/ui/tests.rs::phase_and_git_replace_what_was_there`; `realm/components/status_bar.rs::the_row_shows_the_model_and_git` (a snapshot with no branch shows the model only) |
| status_bar.rs | `model_switch_updates_the_status_bar` | KEEP | A Picker pick reaches the Status Bar through the Agent Store |
| status_bar.rs | `theme_change_keeps_the_status_text` | DELETE | `realm/components/status_bar.rs::an_unchanged_frame_reuses_the_line_and_a_new_model_git_or_theme_rebuilds_it` (the dracula switch keeps the text) |
| status_bar.rs | `turn_ending_requests_a_probe_and_shows_its_snapshot` | KEEP | Frame step: work ending requests a probe whose snapshot shows |
| status_bar.rs | `a_probe_result_reaches_the_status_bar_at_the_start_of_the_next_frame` | KEEP | Background message drained at the start of a frame |
| status_bar.rs | `a_publish_updates_the_frame` | DELETE | kept `a_publish_between_frames_is_shown_by_the_next_frame_tick_without_any_event` (the same path, with the frame boundary) |
| status_bar.rs | `a_publish_between_frames_is_shown_by_the_next_frame_tick_without_any_event` | KEEP | Frame step: a publish between frames is applied by the next Tick |
| status_bar.rs | `a_new_root_takes_effect_once_and_frames_over_an_unchanged_root_repeat_nothing` | KEEP | Frames over an unchanged root: scrollback, draft and commands across Ticks |
| status_bar.rs | `a_frame_notices_the_agent_is_gone_fails_the_awaiting_submission_and_shows_the_error` | KEEP | Frame notices a dropped Live Session; the step halves are in `steps/apply_tests.rs`, the detection is the frame |
| status_bar.rs | `restorations_buffered_while_awaiting_land_ahead_of_the_draft_when_the_agent_closes` | KEEP | Frame wiring of agent-gone with buffered restorations |
| status_bar.rs | `an_outcome_published_just_before_the_agent_closes_still_settles_the_submission` | KEEP | Order of settling versus agent-gone within one frame |
| status_bar.rs | `a_frame_quits_when_the_agent_is_gone_and_nothing_is_left_to_send` | KEEP | Frame wiring of agent-gone to quit |
| status_bar.rs | `a_probe_result_is_applied_by_the_frame_tick_without_a_wake_event` | KEEP | Frame step: background probe result applied by a Tick |
| status_bar.rs | `file_search_results_from_the_background_are_applied_by_the_frame_tick_without_a_wake_event` | KEEP | Frame step: background file search applied by a Tick |
| status_bar.rs | `toggling_the_checklist_between_a_publish_and_the_tick_draws_both_from_one_root` | KEEP | Frame step ordering: publish, toggle, then one draw |
| status_bar.rs | `a_session_published_before_the_loop_starts_is_shown_without_another_publish` | KEEP | `run_loop` shows a Session published before it started |
| status_bar.rs | `startup_runs_one_probe` | KEEP | Startup probe by a real worker thread |
| status_bar.rs | `turn_endings_while_a_probe_runs_queue_exactly_one_rerun` | KEEP | Real probe worker with the frame step; the schedule alone is `git_probe.rs::requests_while_running_collapse_into_one_queued_rerun` |
| status_bar.rs | `the_probe_gets_the_working_directory_and_configured_timeout` | KEEP | Runtime hands its startup metadata to the probe; `git_probe.rs::spawn_hands_the_probe_its_root_and_timeout` covers only `spawn` |
| publish_sync.rs | `a_new_root_publish_and_its_acceptance_in_one_observation_unlock_the_composer` | KEEP | A new root and the acceptance of `/clear` observed together; no step test spans the two |
| publish_sync.rs | `a_frame_with_an_unchanged_session_runs_no_sync_step` | DELETE | `steps/apply_tests.rs::an_unchanged_session_runs_no_step`; `steps/tests.rs::an_unchanged_session_moves_no_cursor` and `a_model_change_moves_no_cursor` |
| publish_sync.rs | `an_interrupted_turn_stays_interrupted_when_a_publish_changes_nothing` | KEEP | Ctrl-C key to hold to later publishes |
| publish_sync.rs | `ctrl_c_while_awaiting_with_an_idle_root_survives_a_child_publish` | KEEP | Ctrl-C while awaiting, then a child publish |
| publish_sync.rs | `the_prompt_panel_stays_armed_across_frames_when_the_session_is_unchanged` | DELETE | `steps/tests.rs::an_unmoved_prompt_does_nothing`; `steps/apply_tests.rs::an_unchanged_session_runs_no_step`; arming at `components/prompt/tests/arming.rs` |
| publish_sync.rs | `an_accepted_submission_clears_the_composer_once_when_the_same_session_is_published_twice` | DELETE | `steps/apply_tests.rs::an_accepted_turn_clears_the_unchanged_draft_once_and_records_history` and `an_unchanged_session_runs_no_step`; `steps/tests.rs::a_model_change_moves_no_cursor` |
| publish_sync.rs | `a_restoration_is_inserted_once_across_later_publishes` | DELETE | `steps/apply_tests.rs::restored_turns_land_ahead_of_the_draft_and_are_acknowledged_once` (a later publish adds neither text nor a second acknowledgment) |
| publish_sync.rs | `a_new_session_id_resets_the_prompt_and_the_transcript` | KEEP | Focus, draw and scrollback across a new Session id |
| publish_sync.rs | `the_prompt_stays_armed_across_an_unrelated_child_publish` | KEEP | Child publish with a prompt on screen, in the frame |
| publish_sync.rs | `an_approval_decided_in_a_child_retires_the_prompt_once` | KEEP | Focus handed back after a child decides; no re-queue on later publishes |
| publish_sync.rs | `a_prompt_in_a_published_session_is_shown_without_any_event` | KEEP | Focus moves to a prompt published without an event |
| publish_sync.rs | `published_mode_drives_the_mode_line_and_a_blank_mode_changes_nothing` | KEEP | Publish to Mode Line through the Agent Store |
| publish_sync.rs | `published_error_shows_until_it_is_cleared_by_the_next_submit` | DELETE | `store/turn.rs::an_error_beats_the_notice_which_beats_the_hold_which_beats_the_session`; `steps/apply_tests.rs::a_published_error_or_failure_notice_survives_a_publish_that_appends_a_turn` |
| publish_sync.rs | `published_preparation_failures_are_shown_once` | DELETE | `steps/apply_tests.rs::a_preparation_failure_is_shown_once_per_batch` |
| publish_sync.rs | `a_published_failure_stays_shown_when_the_session_changes` | DELETE | `steps/apply_tests.rs::a_preparation_failure_is_shown_once_per_batch` and `a_published_error_or_failure_notice_survives_a_publish_that_appends_a_turn`; `steps/tests.rs::a_model_change_moves_no_cursor` |
| publish_sync.rs | `an_identical_failure_after_a_resubmit_is_shown_again_even_if_a_version_was_skipped` | KEEP | A cleared and re-set failure in one publish; the step test has the two publishes apart |
| publish_sync.rs | `a_failed_submission_message_stays_shown_when_the_session_changes` | DELETE | `steps/apply_tests.rs::a_rejected_submission_shows_the_failure_and_keeps_the_draft`; `steps/tests.rs::a_model_change_moves_no_cursor` |
| publish_sync.rs | `accepted_user_turn_clears_the_composer_once_across_many_frames` | DELETE | same covering tests as `an_accepted_submission_clears_the_composer_once_when_the_same_session_is_published_twice` |
| publish_sync.rs | `failed_submission_unlocks_the_composer_and_shows_the_error_once` | DELETE | `steps/apply_tests.rs::a_rejected_submission_shows_the_failure_and_keeps_the_draft`; `steps/tests.rs::a_model_change_moves_no_cursor` (a stale outcome moves no cursor) |
| publish_sync.rs | `builtin_picker_permissions_exit_and_clear_act_exactly_once` | KEEP | Each built-in outcome acts once across many publishes; `steps/apply_tests.rs::a_builtin_outcome_opens_a_picker_the_permissions_panel_or_quits` asserts the first action only |
| published_state.rs | `the_terminal_size_is_read_once_per_draw_and_stays_until_the_next` | KEEP | The Runtime reads the terminal once per draw |
| published_state.rs | `a_harness_sets_the_size_without_a_terminal` | DELETE | tested a harness helper, not a rule (the helper `set_terminal_size` is removed) |
| published_state.rs | `a_question_does_not_accept_keys_before_it_has_been_drawn` | KEEP | Focus and keys with a question not yet drawn |
| published_state.rs | `the_question_stays_armed_across_an_unrelated_child_publish` | KEEP | Child publish with a question on screen, in the frame |
| published_state.rs | `question_drafts_do_not_survive_a_new_session` | DELETE | `components/question_prompt/tests.rs::a_new_root_session_drops_the_drafts_of_the_one_before_it` |
| published_state.rs | `restorations_appear_in_the_publish_that_accepts_the_submission` | DELETE | `steps/apply_tests.rs::a_settling_publish_clears_the_draft_before_its_restorations_land` (now also asserts one `AcknowledgeRestoration` is sent in that publish) |
| published_state.rs | `restorations_appear_in_the_publish_that_fails_the_submission` | KEEP | Failure and a restoration in one publish: the step test has them in two |
| published_state.rs | `a_batch_buffered_across_the_wait_lands_behind_the_batch_of_the_settling_publish` | KEEP | Order of two restoration batches (B, A, draft); no lower test |
| published_state.rs | `ctrl_c_over_a_live_error_shows_interrupted_until_the_turn_inputs_change` | KEEP | no single lower test spans Ctrl-C over a live error and the turn-input reset; pieces: `store/turn.rs::an_override_wins_over_a_live_error_while_the_inputs_are_unchanged`, `an_override_lapses_when_a_turn_input_changes` and `each_turn_input_slice_lapses_an_override_and_nothing_else_does`; `steps/tests.rs::a_child_publish_moves_the_children_but_not_the_turn_inputs` |
| published_state.rs | `after_the_hold_is_released_a_later_turn_at_the_same_ordinal_shows_the_spinner` | DELETE | `steps/apply_tests.rs::a_session_that_reports_the_interruption_releases_the_override_for_later_work` and `the_interrupted_hold_is_released_once_the_cancelled_turn_settles` |
| published_state.rs | `a_plain_end_of_work_probes_git_once` | KEEP | Frame step with a real probe worker |
| published_state.rs | `work_ending_under_a_shown_error_still_probes_git` | KEEP | Frame step with a real probe worker |
| published_state.rs | `a_handled_error_does_not_clear_a_later_pending_model` | DELETE | `steps/apply_tests.rs::an_agent_error_drops_the_pending_model_once_and_a_later_pick_survives_it` |
| published_state.rs | `a_root_that_starts_waiting_after_a_child_leaves_the_childs_prompt_shown` | KEEP | Prompt order across root and child, drawn |
| published_state.rs | `a_root_compaction_keeps_the_prompt_order_and_the_delivered_outcomes` | KEEP | Prompt order and delivered outcomes across a compaction, drawn |
| published_state.rs | `after_a_clear_the_new_sessions_streamed_lines_reach_scrollback_and_the_old_ones_do_not_replay` | KEEP | Scrollback across `/clear` |
| published_state.rs | `todos_rebuilt_with_the_same_content_keep_the_checklist_scroll_and_replaced_ones_reset_it_once` | KEEP | Checklist scroll across publishes; `steps/tests.rs::the_todo_list_compares_by_value_not_by_pointer` covers the comparison only |
| published_state.rs | `the_shown_prompt_is_measured_at_the_frames_width` | KEEP | The prompt is measured at the frame width through the layout |
| published_state.rs | `the_layout_sizes_the_prompt_from_the_rows_the_prompt_wants` | KEEP | Layout gives the prompt its rows and follows a changed body. Split in the pruning into two kept tests, `the_prompt_gets_the_rows_it_wants` and `a_second_call_changes_the_prompts_body_and_the_layout_follows`; listed once under its old name |
| mode_line.rs | `mode_line_starts_with_the_current_mode` | DELETE | `realm/components/mode_line.rs::the_row_shows_the_mode_or_the_exit_prompt`; kept `published_mode_drives_the_mode_line_and_a_blank_mode_changes_nothing` asserts the start |
| mode_line.rs | `mode_changed_updates_the_mode_line` | DELETE | kept `publish_sync.rs::published_mode_drives_the_mode_line_and_a_blank_mode_changes_nothing` (the same publish of "plan") |
| mode_line.rs | `ticks_inside_the_window_keep_the_exit_prompt` | KEEP | The 1500 ms exit window against the Runtime clock; no lower test asserts the boundary |
| mode_line.rs | `ticks_past_the_window_restore_the_mode_line` | KEEP | The 1500 ms exit window against the Runtime clock |
| mode_line.rs | `a_second_press_inside_the_window_quits` | KEEP | The 1500 ms exit window against the Runtime clock |
| mode_line.rs | `a_press_after_the_window_arms_again_instead_of_quitting` | KEEP | The 1500 ms exit window against the Runtime clock |
| mode_line.rs | `editing_the_composer_disarms_the_exit_prompt` | DELETE | `realm/components/mode_line.rs::an_edit_of_the_draft_takes_the_exit_prompt_away`; `store/ui/tests.rs::exit_is_disarmed_after_any_draft_change` |
| mode_line.rs | `running_a_built_in_from_the_command_picker_disarms_the_exit_prompt` | KEEP | A Picker action disarms the exit held in the UI Store |
| mode_line.rs | `clearing_the_draft_with_ctrl_c_leaves_no_exit_prompt` | DELETE | `realm/interrupt/tests.rs::carrying_out_the_draft_and_exit_steps` and the "idle draft is cleared by Ctrl-C" case of `the_interrupt_order_is_prompt_then_work_then_draft_then_exit` |
| mode_line.rs | `submitting_disarms_the_exit_prompt` | KEEP | A submission disarms the exit held in the UI Store |
| mode_line.rs | `a_mode_change_while_armed_shows_once_the_window_ends` | KEEP | A publish while the exit prompt shows, then the window ends |
| mode_line.rs | `interrupt_while_streaming_does_not_arm_the_exit_prompt` | DELETE | `realm/interrupt/tests.rs::the_interrupt_order_is_prompt_then_work_then_draft_then_exit` ("streaming work is cancelled before the draft is cleared") and `carrying_out_a_cancel_sends_it_holds_the_interruption_and_disarms_the_exit` |
| mode_line.rs | `interrupt_with_a_non_empty_composer_does_not_arm_the_exit_prompt` | DELETE | `realm/interrupt/tests.rs::carrying_out_the_draft_and_exit_steps` (clear, then arm on the second press) |
| mode_line.rs | `theme_change_keeps_the_mode_line_text` | DELETE | `realm/components/mode_line.rs::an_unchanged_frame_reuses_the_line_and_an_armed_exit_or_new_theme_rebuilds_it` (the dracula switch keeps the text) |
| mode_line.rs | `input_limit_error_reaches_the_activity_row_without_waiting_for_a_tick` | KEEP | The too-large rejection reaches the Activity Row through the submit path |
| mode_line.rs | `esc_on_an_idle_empty_composer_neither_arms_nor_quits` | DELETE | `realm/interrupt/tests.rs::the_interrupt_order_is_prompt_then_work_then_draft_then_exit` ("Esc on an idle empty Composer does nothing") |
| mode_line.rs | `esc_inside_the_exit_window_does_not_confirm_the_exit` | DELETE | the same table ("Esc inside the window does not confirm the exit") |
| mode_line.rs | `esc_still_cancels_active_work` | DELETE | the same table ("a submission the Agent has not answered is active work", Esc) and `carrying_out_a_cancel_sends_it_holds_the_interruption_and_disarms_the_exit` |
| mode_line.rs | `esc_still_clears_a_draft` | DELETE | the same table ("an idle draft is cleared by Esc") |
| view_render.rs | `view_calls_draw_with_height_for_exact_height` | KEEP | The viewport height the Runtime hands the terminal |
| view_render.rs | `view_height_grows_with_composer_lines` | KEEP | Keys in the Composer to the viewport height drawn |
| view_render.rs | `view_height_caps_at_terminal_height` | KEEP | Keys in the Composer to the viewport height, capped |
| view_render.rs | `render_smoke_test_exercises_view_path` | DELETE | kept `render_includes_stream_status_and_composer_areas` draws the same frame and asserts its rows |
| view_render.rs | `a_signal_quits_the_run_loop_despite_an_unsent_draft_and_an_open_question` | KEEP | `run_loop` honours the external quit flag |
| view_render.rs | `run_loop_inserts_startup_banner_before_rendering` | KEEP | `run_loop` order: banner, then render |
| view_render.rs | `render_includes_stream_status_and_composer_areas` | KEEP | Whole-frame row order through the terminal |
| view_render.rs | `main_view_stays_panel_less_with_separator_composer_and_plain_status` | KEEP | Whole-frame look through the terminal |
| view_render.rs | `rendering_with_picker_replaces_status_area_without_changing_projection` | KEEP | Picker in the footer over the live projection and the viewport height |
| view_render.rs | `theme_picker_renders_inline_list_rows` | KEEP | Modal viewport height and rows through the terminal |
| view_render.rs | `picker_view_grows_status_area_height` | DELETE | kept `rendering_with_picker_replaces_status_area_without_changing_projection` asserts the same height (16) |
| view_render.rs | `status_area_height_is_capped_and_clamped_by_terminal_space` | PORT | `realm/layout/tests.rs::a_picker_is_capped_by_its_rows_and_clamped_by_the_terminal_space` (new; assertions unchanged) |
| view_render.rs | `active_picker_hides_status_text_rendering` | KEEP | A Picker hides the Activity text while streaming |
| view_render.rs | `mode_line_is_the_bottom_row` | DELETE | `realm/layout/tests.rs::the_areas_run_stream_composer_status_mode_line` (the Mode Line ends the viewport) and kept `view_calls_draw_with_height_for_exact_height` (the height includes it) |
| view_render.rs | `mode_line_stays_visible_with_a_picker_open` | KEEP | Mode Line below an open Picker, drawn |
| view_render.rs | `composer_height_cap_reserves_the_mode_line` | PORT | `realm/layout/tests.rs::a_long_draft_still_leaves_the_mode_line_its_row` (new; assertions unchanged) |
| view_render.rs | `picker_height_leaves_room_for_the_composer_gap_and_mode_line` | PORT | `realm/layout/tests.rs::a_picker_is_capped_by_its_rows_and_clamped_by_the_terminal_space` (new; both cases) |
| stream_replanning.rs | `streaming_text_tick_updates_activity_without_replanning_projection` | KEEP | Frame step: a Tick over streaming text keeps the plan |
| stream_replanning.rs | `running_thinking_replans_the_projection_on_every_phase` | KEEP | Frame step: the phase reaches the plan while reasoning runs |
| stream_replanning.rs | `the_phase_replans_only_while_the_published_turns_have_running_reasoning` | KEEP | Frame step: the phase input follows the published turns |
| stream_replanning.rs | `a_reasoning_turn_replans_the_stream_at_most_four_times_a_second` | KEEP | Frame clock to phase rate |
| stream_replanning.rs | `flush_stable_uncommitted_lines_use_same_projection_params_as_live_render` | KEEP | Scrollback flush on restore uses the live theme and width |
| stream_replanning.rs | `representative_session_history_matches_previously_streamed_stable_lines` | KEEP | Restored scrollback equals the streamed lines |
| stream_replanning.rs | `composer_changed_replans_latest_session_without_new_snapshot` | KEEP | A Composer edit changes the layout, which commits more lines |
| stream_replanning.rs | `composer_changed_does_not_commit_streaming_partial_tail` | KEEP | The same with a streaming partial tail |
| stream_replanning.rs | `restore_flushes_stable_uncommitted_lines` | KEEP | Terminal restore flushes the lines a failed insert left |
| stream_replanning.rs | `restore_does_not_flush_unstable_streaming_partial` | KEEP | Terminal restore leaves an unstable partial |
| stream_replanning.rs | `interrupted_session_snapshot_sets_interrupted_status` | PORT | `store/turn.rs::a_session_says_what_its_own_turn_is_doing` (new): a last turn that is Interrupted; the row text is `views/activity.rs::the_row_says_what_the_turn_is_doing` |
| stream_replanning.rs | `pending_user_turn_snapshot_keeps_loader_visible_before_provider_start` | PORT | `store/turn.rs::a_user_turn_the_agent_has_not_started_on_is_already_work` (new): a pending user turn is Streaming; the row text is `views/activity.rs::the_row_says_what_the_turn_is_doing` |
| stream_replanning.rs | `submitting_user_turn_snapshot_keeps_loader_visible_before_provider_start` | PORT | `store/turn.rs::a_user_turn_the_agent_has_not_started_on_is_already_work` (new): a submitting user turn is Streaming; the row text is `views/activity.rs::the_row_says_what_the_turn_is_doing` |
| stream_replanning.rs | `awaiting_tool_response_snapshot_sets_active_waiting_status` | PORT | `store/turn.rs::a_session_says_what_its_own_turn_is_doing` (new): an active assistant turn awaits the tool response; the row text is `views/activity.rs::the_row_says_what_the_turn_is_doing` |
| stream_projection.rs | `streaming_snapshot_updates_live_projection_without_committed_history` | KEEP | Publish to live tail and commit cursor, through the frame |
| stream_projection.rs | `streaming_snapshot_renders_thinking_items_in_live_projection` | DELETE | `views/projection/tests/item_cards_and_blocks.rs::running_thinking_items_use_spinner_prefix`; the publish-to-live path is the kept `streaming_snapshot_updates_live_projection_without_committed_history` |
| stream_projection.rs | `streaming_snapshot_sanitizes_live_projection` | DELETE | `views/projection/tests/stable_prefix_and_commit_plan.rs::rendered_lines_are_sanitized` |
| stream_projection.rs | `finalized_assistant_snapshot_without_terminal_commits_stable_projection` | DELETE | kept `finalized_snapshot_commits_history_through_terminal` (the same publish with a terminal); `store/ui/stream_section.rs::commit_hands_each_stable_line_to_insert_once` |
| stream_projection.rs | `finalized_snapshot_commits_history_through_terminal` | KEEP | Publish to terminal insert and commit cursor |
| stream_projection.rs | `new_session_snapshot_resets_stale_committed_cursor_state` | KEEP | A new Session resets the commit cursor held in the UI Store |
| stream_projection.rs | `empty_new_session_clears_previous_stream_content` | KEEP | The same for an empty new Session |
| stream_projection.rs | `waiting_input_grows_scrolls_and_shrinks_the_rendered_viewport` | KEEP | Viewport height and scrollback commits as a waiting input grows and settles |
| stream_projection.rs | `waiting_viewport_reflows_on_resize_and_reserves_controls_until_rejection` | KEEP | Viewport reflow on resize with a Picker and a rejection |
| stream_projection.rs | `finalized_snapshot_does_not_advance_commit_when_terminal_insert_fails` | DELETE | `store/ui/stream_section.rs::a_failed_insert_leaves_the_lines_live_and_is_retried` |
| stream_projection.rs | `snapshot_handling_uses_terminal_width_for_stream_lines` | DELETE | `views/stream_section.rs::sync_replans_only_when_width_theme_tick_or_session_change`; the Runtime feeding the width is kept in `question_panel.rs::session_render_cache_survives_height_only_changes_and_updates_on_new_content` |
| scrollback.rs | `a_child_only_publish_inserts_nothing_and_leaves_the_root_frame_unchanged` | KEEP | Scrollback commit behaviour through the terminal: each stable line once across publishes, resizes, theme changes and the Inspector; inherently Runtime-level |
| scrollback.rs | `a_child_only_publish_does_not_re_plan_or_re_cut_the_root_stream_section` | KEEP | Scrollback commit behaviour through the terminal: each stable line once across publishes, resizes, theme changes and the Inspector; inherently Runtime-level |
| scrollback.rs | `scrollback_receives_each_stable_line_once_across_resize_theme_change_and_the_inspector` | KEEP | Scrollback commit behaviour through the terminal: each stable line once across publishes, resizes, theme changes and the Inspector; inherently Runtime-level |
| scrollback.rs | `stable_lines_are_inserted_once_over_many_publishes` | KEEP | Scrollback commit behaviour through the terminal: each stable line once across publishes, resizes, theme changes and the Inspector; inherently Runtime-level |
| scrollback.rs | `a_theme_change_re_renders_the_stream_section_without_committing_it_again` | KEEP | Scrollback commit behaviour through the terminal: each stable line once across publishes, resizes, theme changes and the Inspector; inherently Runtime-level |
| scrollback.rs | `view_does_not_replan_the_stream_section` | KEEP | Scrollback commit behaviour through the terminal: each stable line once across publishes, resizes, theme changes and the Inspector; inherently Runtime-level |
| scrollback.rs | `resize_between_commits_never_duplicates_or_drops_scrollback` | KEEP | Scrollback commit behaviour through the terminal: each stable line once across publishes, resizes, theme changes and the Inspector; inherently Runtime-level |
| scrollback.rs | `delegated_result_delivered_after_later_turns_is_committed_once_in_delivery_order` | KEEP | Scrollback commit behaviour through the terminal: each stable line once across publishes, resizes, theme changes and the Inspector; inherently Runtime-level |
| scrollback.rs | `delegated_result_is_committed_only_once_accepted_even_if_delivery_reverts` | KEEP | Scrollback commit behaviour through the terminal: each stable line once across publishes, resizes, theme changes and the Inspector; inherently Runtime-level |
| scrollback.rs | `resize_across_delegated_result_delivery_never_duplicates_or_drops_scrollback` | KEEP | Scrollback commit behaviour through the terminal: each stable line once across publishes, resizes, theme changes and the Inspector; inherently Runtime-level |
| scrollback.rs | `resize_inside_streaming_answer_after_item_cards_keeps_scrollback_exact` | KEEP | Scrollback commit behaviour through the terminal: each stable line once across publishes, resizes, theme changes and the Inspector; inherently Runtime-level |
| scrollback.rs | `resize_after_new_session_never_replays_the_previous_sessions_scrollback` | KEEP | Scrollback commit behaviour through the terminal: each stable line once across publishes, resizes, theme changes and the Inspector; inherently Runtime-level |
| runtime_lifecycle.rs | `validation_app_mounts_initial_components` | KEEP | The mounted set and initial focus of the App |
| runtime_lifecycle.rs | `run_restores_terminal_when_initial_view_fails` | KEEP | `run` restores the terminal on failure |
| runtime_lifecycle.rs | `startup_banner_is_inserted_once_before_first_view` | KEEP | The banner reaches scrollback once; `views/banner.rs` covers only its lines |
| runtime_lifecycle.rs | `current_theme_name_tracks_configured_theme` | KEEP | Startup theme reaches the UI Store through the Runtime build |
| runtime_lifecycle.rs | `status_changes_on_submit_snapshot_interrupt_and_error` | KEEP | Submit, publish, Ctrl-C and error through the Activity Row and Status Bar |
| runtime_lifecycle.rs | `error_text_in_the_activity_row_is_sanitized` | DELETE | `views/activity.rs::error_text_is_sanitized` |
| runtime_lifecycle.rs | `activity_row_hides_after_the_next_submit` | KEEP | A submit clears the error shown; the clearing is the Runtime submit path |
| runtime_lifecycle.rs | `activity_text_spins_while_streaming` | KEEP | The frame clock drives the spinner phase every 250 ms |
| runtime_lifecycle.rs | `model_dispatches_existing_agent_command_protocol` | DELETE | `store/agent.rs::each_action_sends_its_command` and `store/agent/submission.rs::submit_sends_the_command_and_records_the_wait` |
| runtime_lifecycle.rs | `observe_agent_updates_model_from_the_published_session` | DELETE | kept `status_bar.rs::a_session_published_before_the_loop_starts_is_shown_without_another_publish` and `stream_projection.rs::streaming_snapshot_updates_live_projection_without_committed_history` |
| runtime_lifecycle.rs | `disconnect_after_submission_failure_keeps_draft_available` | DELETE | `steps/apply_tests.rs::the_agent_going_away_keeps_an_error_already_shown` (new; the submission failure's error survives the disconnect) and `steps/apply_tests.rs::the_agent_going_away_quits_on_an_empty_draft_or_a_quit_and_shows_the_error_on_any_other` and `the_agent_going_away_ends_the_wait_for_a_submission_and_is_handled_once`; `realm/interrupt/tests.rs::carrying_out_the_draft_and_exit_steps` |
| runtime_lifecycle.rs | `agent_closed_quits_when_the_agent_is_gone` | DELETE | `steps/apply_tests.rs::the_agent_going_away_quits_on_an_empty_draft_or_a_quit_and_shows_the_error_on_any_other` |
| frame_tick.rs | `the_cursor_cell_alternates_every_500_ms_of_clock_time` | KEEP | Frame tick, draw count, cursor blink or focus derivation: the frame loop itself |
| frame_tick.rs | `an_idle_run_draws_once_per_frame_tick` | KEEP | Frame tick, draw count, cursor blink or focus derivation: the frame loop itself |
| frame_tick.rs | `ticks_queued_during_a_slow_draw_merge_into_it` | KEEP | Frame tick, draw count, cursor blink or focus derivation: the frame loop itself |
| frame_tick.rs | `a_tick_soon_after_a_frame_that_fits_the_interval_still_draws` | KEEP | Frame tick, draw count, cursor blink or focus derivation: the frame loop itself |
| frame_tick.rs | `ticks_stacked_behind_a_slow_frame_draw_once` | KEEP | Frame tick, draw count, cursor blink or focus derivation: the frame loop itself |
| frame_tick.rs | `a_key_queued_behind_stacked_ticks_is_handled_and_drawn_by_the_next_frame` | KEEP | Frame tick, draw count, cursor blink or focus derivation: the frame loop itself |
| frame_tick.rs | `a_streaming_run_draws_at_most_once_per_frame` | KEEP | Frame tick, draw count, cursor blink or focus derivation: the frame loop itself |
| frame_tick.rs | `the_cursor_does_not_flicker_when_frames_come_faster_than_the_blink` | KEEP | Frame tick, draw count, cursor blink or focus derivation: the frame loop itself |
| frame_tick.rs | `a_cleared_composer_keeps_a_hidden_cursor_hidden` | KEEP | Frame tick, draw count, cursor blink or focus derivation: the frame loop itself |
| frame_tick.rs | `a_polled_event_without_a_message_still_moves_focus_to_the_derived_screen` | KEEP | Frame tick, draw count, cursor blink or focus derivation: the frame loop itself |
| layout.rs | `validation_model_can_hold_command_sink_and_agent_view_together` | DELETE | `store/agent.rs::each_action_sends_its_command` and `store/turn.rs::a_user_turn_the_agent_has_not_started_on_is_already_work`/`only_streaming_and_awaiting_are_active` |
| layout.rs | `handle_event_updates_model_without_old_msg_channel` | DELETE | `realm/interrupt/tests.rs::carrying_out_the_draft_and_exit_steps` asserts quit; a Tick is a no-op in every frame test |
| layout.rs | `idle_activity_is_blank_and_status_bar_shows_the_model` | DELETE | `views/activity.rs::the_row_says_what_the_turn_is_doing` and `realm/components/status_bar.rs::the_startup_model_shows_until_a_session_or_a_pending_model_has_one` |
| layout.rs | `composer_height_tracks_text_line_count` | PORT | `realm/layout/tests.rs::the_composer_follows_its_draft_up_to_the_room_the_terminal_leaves` (new; heights 3 and 4); the key path stays in kept `view_render.rs::view_height_grows_with_composer_lines` |
| layout.rs | `composer_height_uses_available_layout_space` | PORT | same new test (24 rows, 30 lines gives 20) |
| layout.rs | `composer_height_keeps_minimum_for_small_viewports` | PORT | same new test (4 rows gives 3) |
| layout.rs | `layout_metrics_use_full_terminal_height_cap` | PORT | `realm/layout/tests.rs::a_long_draft_in_a_small_terminal_fills_the_whole_terminal_height` (new; assertions unchanged, plus the sum) |
| layout.rs | `layout_areas_order_stream_composer_status_mode_line` | PORT | `realm/layout/tests.rs::the_areas_run_stream_composer_status_mode_line` (new) |
| layout.rs | `layout_areas_insert_activity_row_while_streaming` | PORT | `realm/layout/tests.rs::the_activity_row_sits_between_the_stream_and_the_composer` (new) |
| footer_rows.rs | `selecting_the_current_model_leaves_no_pending_model` | DELETE | `store/agent/submission.rs::picking_the_model_in_force_stays_unpending_until_an_earlier_pick_is_in_flight`; the provider chain reading the current model is `components/picker/tests/modal.rs::the_providers_chain_reads_the_model_in_force_when_a_provider_is_chosen` |
| footer_rows.rs | `a_tool_progress_publish_leaves_the_status_and_mode_rows_unchanged` | KEEP | The three footer components share one Runtime; a tool progress publish rebuilds none |
| footer_rows.rs | `a_child_only_publish_does_not_rebuild_the_footer_rows` | KEEP | A child publish rebuilds none of the footer rows |
| footer_rows.rs | `each_footer_row_rebuilds_only_for_its_own_change` | KEEP | Git, mode and spinner each reach only their own row |
| footer_rows.rs | `an_open_agents_picker_refreshes_when_the_root_delivers_a_childs_result` | KEEP | Picker rows follow the root delivering a result; `picker/tests/modal.rs::the_agents_rows_follow_the_children_while_it_is_open` covers only a new child |
| footer_rows.rs | `an_open_agents_picker_empties_when_a_new_session_clears_the_children` | KEEP | Picker rows follow a new Session clearing the children |
| footer_rows.rs | `picking_the_current_model_after_an_in_flight_pick_shows_the_current_model` | DELETE | `store/agent/submission.rs::picking_the_model_in_force_stays_unpending_until_an_earlier_pick_is_in_flight` and `store/agent.rs::model_name_is_pending_then_the_sessions_then_the_startup_name` |
| short_terminal.rs | `short_terminals_give_up_the_mode_line_then_the_status_bar` | PORT | `realm/layout/tests.rs::short_terminals_give_up_the_mode_line_then_the_status_bar` (new; moved verbatim, `measured` now calls `layout::measure` beside it) |
| short_terminal.rs | `short_terminals_keep_a_composer_text_row` | PORT | `realm/layout/tests.rs::short_terminals_keep_a_composer_text_row` (new; moved verbatim, `measured` now calls `layout::measure` beside it) |
| short_terminal.rs | `an_open_picker_keeps_its_row_in_a_short_terminal` | PORT | `realm/layout/tests.rs::an_open_picker_keeps_its_row_in_a_short_terminal` (new; moved verbatim, `measured` now calls `layout::measure` beside it) |
| short_terminal.rs | `an_open_picker_keeps_a_composer_text_row_while_streaming` | PORT | `realm/layout/tests.rs::an_open_picker_keeps_a_composer_text_row_while_streaming` (new; moved verbatim, `measured` now calls `layout::measure` beside it) |
| short_terminal.rs | `a_tall_enough_terminal_shows_the_whole_picker` | PORT | `realm/layout/tests.rs::a_tall_enough_terminal_shows_the_whole_picker` (new; moved verbatim, `measured` now calls `layout::measure` beside it) |
| short_terminal.rs | `rows_never_exceed_the_terminal_with_a_picker_open` | PORT | `realm/layout/tests.rs::rows_never_exceed_the_terminal_with_a_picker_open` (new; moved verbatim, `measured` now calls `layout::measure` beside it) |
| live_tool_progress.rs | `live_shell_output_renders_while_the_tool_is_running_and_disappears_when_it_settles` | KEEP | A progress change replans the Stream Section and settling drops it; `views/stream_section.rs` has no progress case |
| live_tool_progress.rs | `progress_left_in_the_live_state_is_not_shown_for_a_settled_tool` | DELETE | `views/tool_progress.rs::a_tool_that_is_not_running_or_has_no_progress_has_no_output` |
| live_tool_progress.rs | `generic_progress_renders_its_text_while_running` | DELETE | `views/tool_progress.rs::a_non_shell_tool_shows_its_progress_text_in_the_root_a_child_block_and_the_inspector` |

### Counts

| file | before | after (kept) | deleted | ported |
|---|---|---|---|---|
| status_bar.rs | 22 | 17 | 5 | 0 |
| publish_sync.rs | 20 | 10 | 10 | 0 |
| published_state.rs | 19 | 14 | 5 | 0 |
| mode_line.rs | 19 | 8 | 11 | 0 |
| view_render.rs | 17 | 11 | 3 | 3 |
| stream_replanning.rs | 14 | 10 | 0 | 4 |
| stream_projection.rs | 11 | 6 | 5 | 0 |
| scrollback.rs | 12 | 12 | 0 | 0 |
| runtime_lifecycle.rs | 12 | 7 | 5 | 0 |
| frame_tick.rs | 10 | 10 | 0 | 0 |
| layout.rs | 9 | 0 | 3 | 6 |
| footer_rows.rs | 7 | 5 | 2 | 0 |
| short_terminal.rs | 6 | 0 | 0 | 6 |
| live_tool_progress.rs | 3 | 1 | 2 | 0 |
| **total** | 181 | 111 | 51 | 19 |

`layout.rs` and `short_terminal.rs` were removed from `run/tests.rs`: their tests called `layout::measure` and never touched the Runtime, so they moved beside it (`realm/layout/tests.rs`, split out of `layout.rs`). Ported counts are per Runtime test; 15 ported tests became 14 new ones: 12 in `realm/layout/tests.rs` and 2 in `store/turn.rs` (4 Runtime tests became 2 there).

Helpers removed because nothing uses them now: `esc`, `provider_entries`, `provider_picker_model`, `snapshot_with_model`, `measured`, `picker_of` and the layout constant re-exports in `fixtures.rs`, and `Runtime::set_terminal_size` in the harness.

Harness split under 500 lines: `harness.rs` (the `UiHarness`) and `runtime_ext.rs` (the test-only `Runtime` and `RuntimeOpts` methods); `fixtures.rs` (model builders and drivers) and `session_fixtures.rs` (Session, turn and call builders); `scrollback.rs` and `scrollback_resize.rs` (resize and delegated delivery).

### Notes on doubtful calls

- Most of group 3 is KEEP because `run/` is where the frame steps, the background probe, the exit window and the terminal live; the step tests below cover what each step does, not that the frame runs it.
- `a_frame_with_an_unchanged_session_runs_no_sync_step` and the `once` family in `publish_sync.rs` are DELETE on the strength of the step cursor tests (`steps/tests.rs`) plus `steps/apply_tests.rs`. The exactly-once built-ins test is KEEP: `a_builtin_outcome_opens_a_picker_the_permissions_panel_or_quits` asserts the first action only.
- `restorations_appear_in_the_publish_that_fails_the_submission` and `a_batch_buffered_across_the_wait_lands_behind_the_batch_of_the_settling_publish` are KEEP: the step test covers a restoration held then failed, not a failure and a restoration in one publish, nor the `B, A, draft` order.
- `ctrl_c_over_a_live_error_shows_interrupted_until_the_turn_inputs_change` is KEEP: covered below only in pieces (`store/turn.rs`, `realm/interrupt/tests.rs`).
- The mode line exit-window tests are KEEP: the 1500 ms boundary against the Runtime clock is asserted nowhere below (`store/ui/tests.rs` takes `now` as an argument).
- `composer_height_tracks_text_line_count` lost its key path when ported (the Shift+Enter loop); `view_render.rs::view_height_grows_with_composer_lines` still drives keys to the viewport height.
- `streaming_snapshot_renders_thinking_items_in_live_projection` is DELETE although its exact text (`Thought: I think` then the answer) is not asserted below; the projection test asserts the card title and the kept `streaming_snapshot_updates_live_projection_without_committed_history` asserts the publish-to-live path.
- `a_harness_sets_the_size_without_a_terminal` is DELETE: it tested a test helper.
- `an_open_agents_picker_empties_when_a_new_session_clears_the_children` and the sibling refresh test are KEEP: the Picker test covers a new child only, not a result delivered by the root or a cleared Session.

## Totals

Unique Runtime tests (`src/ui/realm/run/tests/`) before and after the three groups. Method: script (`/tmp/ledger.py`, not committed) over the verdict rows (`| file.rs | `test` | VERDICT |`), grouped by `## Group N` section, counting one row per original test; the per-file Counts tables and this table are generated from the same rows, and the 436 `#[test]` functions in `cedc251:src/ui/realm/run/tests/` were checked against the row names (the only difference was the split test below).

| group | before | after (kept) | deleted | ported |
|---|---|---|---|---|
| 1 | 112 | 10 | 77 | 25 |
| 2 | 143 | 56 | 60 | 27 |
| 3 | 181 | 111 | 51 | 19 |
| **total** | 436 | 177 | 188 | 71 |

436 Runtime tests became 177 (59% fewer). `the_layout_sizes_the_prompt_from_the_rows_the_prompt_wants` was split into two kept tests during the pruning; it is listed once, under its old name. The 71 ported Runtime tests became fewer new lower-layer tests (several share one), so the rules the deleted and ported tests asserted are now pinned at the store, component, step or view that owns them. The 177 that remain assert cross-component wiring, frame-step ordering and terminal, scrollback or viewport behaviour.

### Review follow-ups

Rules a review found no longer pinned, now covered at the lowest layer that reaches the branch (each new test was checked to fail with the branch broken):

- An error already shown survives the Agent going away: `realm/steps/apply_tests.rs::the_agent_going_away_keeps_an_error_already_shown`.
- The chip count and the selection and note across a new waiting session: `realm/components/permission_prompt/tests.rs` (two new tests, see group 2 rows).
- A squeezed prompt fills the frame: restored as Runtime KEEP (`prompt_panel.rs::a_squeezed_question_fills_the_frame`), because only the App view draws it.
- A sent call's tab says `Sent; waiting for the agent.`: asserted in `permission_prompt/tests.rs::a_sent_call_cannot_be_decided_again`.
- Not Runtime tests, so without a row above: `forgetting_other_sessions_keeps_only_the_answers_of_the_one_given` (a component test deleted earlier) is replaced by `realm/components/question_prompt/tests.rs::a_new_root_session_keeps_the_answers_given_to_its_own_questions` (shows the kept question directly under the next root's id, because the store cannot answer a session's question before it is the root); a live error stops showing once the Agent clears it is `store/turn.rs::a_live_error_stops_showing_once_the_agent_clears_it`; a failed outcome ends the wait is asserted in `steps/apply_tests.rs::a_rejected_submission_shows_the_failure_and_keeps_the_draft`.

### Known gaps

- The agent blocks height sweep over 1..24 rows was dropped; `views/agent_blocks.rs` covers heights 12, 6 and 2 only.
- `Rig::interrupt` in `steps/apply_tests.rs` re-implements `Interrupter::cancel_work`; only `realm/interrupt/tests.rs` pins the real one, so the two can drift.
- The `published_state.rs` prompt-row test (`the_prompt_gets_the_rows_it_wants`) asserts only `>=` the wanted rows, not the exact allocation.
- The mode pick test asserts the shown mode is unchanged until a Session carries it, but no mutation of the store can break that (it holds no pending mode), so it guards the picker sending the command rather than a local mode.
