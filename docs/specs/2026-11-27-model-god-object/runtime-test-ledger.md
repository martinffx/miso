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
