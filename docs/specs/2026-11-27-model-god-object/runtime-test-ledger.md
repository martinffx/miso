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
| mode_picker.rs | `mode_selection_sends_set_mode_and_waits_for_acknowledgement` | DELETE | `realm/components/picker/tests/modal.rs::selecting_a_mode_sends_set_mode_and_closes`; `store/agent.rs::mode_is_the_sessions_once_published_else_the_startup_mode` |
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
| builtin_commands.rs | `clear_acceptance_clears_the_draft_without_a_new_session_command` | DELETE | `realm/steps/apply_tests.rs::an_accepted_turn_clears_the_unchanged_draft_once_and_records_history` (acceptance clears; `finish_accepted` sends nothing for `NewSession`) |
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
| prompt_panel.rs | `the_chip_counts_a_session_that_starts_waiting_behind_the_shown_one` | DELETE | `realm/components/permission_prompt/tests.rs::the_chip_names_the_session_and_its_place_in_the_queue`; `store/agent/prompt_queue/tests.rs::children_wait_after_the_root` |
| prompt_panel.rs | `a_new_waiting_session_keeps_the_selection_and_note_on_the_shown_prompt` | DELETE | `realm/components/permission_prompt/tests.rs::a_republish_of_the_same_head_keeps_the_tab_and_the_arming`; `realm/components/prompt/tests/key_handling.rs::drafts_and_notes_survive_a_reconcile_for_surviving_keys`; `store/agent/prompts/tests.rs::the_head_is_the_session_that_waited_first_and_survives_a_republish` |
| prompt_panel.rs | `a_refused_reply_for_a_question_no_longer_shown_tells_the_user_and_keeps_its_answers` | PORT | `realm/steps/apply_tests.rs::a_question_reply_the_agent_did_not_apply_is_told_unless_that_question_is_the_one_shown` (new); answers kept: `realm/components/question_prompt/tests.rs::a_question_offered_again_repeats_the_reply_that_was_refused` |
| prompt_panel.rs | `a_call_waiting_behind_an_open_picker_does_not_take_its_keys` | KEEP | Key routing between a picker and a waiting prompt |
| prompt_panel.rs | `a_question_arriving_over_an_open_picker_closes_it_and_takes_the_keys` | KEEP | Focus and keys move from the Picker to the Question |
| prompt_panel.rs | `an_approval_arriving_over_an_open_picker_closes_it_and_takes_the_frame` | DELETE | `realm/steps/tests.rs::a_prompt_appearing_where_none_was_closes_the_picker`; `realm/steps/apply_tests.rs::a_prompt_appearing_closes_the_picker_once`; focus half is the kept `a_question_arriving_over_an_open_picker_closes_it_and_takes_the_keys` |
| prompt_panel.rs | `an_approval_arriving_over_the_command_picker_puts_the_users_draft_back` | KEEP | Step closes the Picker component, which gives the draft back to the Composer |
| prompt_panel.rs | `a_prompt_over_a_draft_with_unread_rows_points_at_scrolling` | DELETE | `realm/components/prompt/tests/arming.rs::enter_is_inert_while_the_required_rows_are_cut_off` (asserts `read the rest`) |
| prompt_panel.rs | `a_small_terminal_gives_the_prompt_the_whole_frame_and_the_draft_returns_after_it` | KEEP | Composer hidden by the layout and drawn again after the prompt |
| prompt_panel.rs | `a_squeezed_question_fills_the_frame` | DELETE | `store/screen.rs::a_prompt_over_the_root_fills_a_squeezed_frame` (both kinds) |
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
| prompt_rejection.rs | `approving_through_the_panel_starts_the_call` | DELETE | `store/agent/prompts/tests.rs::a_sent_mark_goes_when_the_session_stops_listing_the_call`; focus back to the Composer: the kept idle-composer test |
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
| prompt_panel.rs | 19 | 7 | 11 | 1 |
| prompt_rejection.rs | 13 | 2 | 9 | 2 |
| approval_queue.rs | 12 | 3 | 8 | 1 |
| question_panel.rs | 10 | 5 | 4 | 1 |
| shell_approval.rs | 2 | 1 | 0 | 1 |
| interrupt_hold.rs | 14 | 2 | 3 | 9 |
| child_inspector.rs | 17 | 4 | 4 | 9 |
| agent_events.rs | 9 | 2 | 4 | 3 |
| agent_blocks.rs | 4 | 3 | 1 | 0 |
| agent_viewport.rs | 5 | 0 | 5 | 0 |
| todo_checklist.rs | 14 | 6 | 8 | 0 |
| **total** | 143 | 54 | 62 | 27 |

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
