# Deliberate breaks

Each line is a small fault in the source that a test has to notice. To check the tests after a change, put one in, run
`cargo test --release -p scriptorium-midi`, see it fail, and take it out again. The last two are not noticed, and the table says why.

## `src/read.rs`

| The fault | Seen by |
| --- | --- |
| A song may go on beyond `MAX_TICK`. | `a_song_that_goes_on_beyond_the_last_tick_is_refused` |
| An event without its kind at the start of a track is taken for a note. | `a_damaged_file_says_where` |
| A meta event does not end the running status. | the same |
| A system exclusive event does not end it. | the same |
| The running status is never remembered. | `notes_made_by_chance_come_back_with_the_same_starts_and_ends` |
| A tempo of 0 is taken. | `a_damaged_file_says_where` |
| A meter with a power above 7 is taken. | the same |
| A meter with the numerator 0 is taken. | the same |
| A note of velocity 0 begins a note. | `every_kind_of_event_is_read_from_bytes_made_by_hand` |
| Such a note's end has velocity 0, not 64. | the same |
| Pitch bend is off by one. | the same |
| The two halves of a pitch bend are exchanged. | the same |
| A film frame may have 0 ticks. | `a_damaged_file_says_where` |
| 29 frames a second are refused. | `a_tick_can_be_a_part_of_a_film_frame` |
| A missing end of a track is not counted. | `a_missing_end_or_a_wrong_number_of_tracks_is_told_and_the_notes_are_read` |
| Rubbish after a track is taken for the end of the file while tracks are missing. | `a_damaged_file_says_where` |
| A part of another kind is not counted. | `what_is_not_known_is_skipped_by_its_length_and_counted` |
| A system exclusive event is not counted. | the same |
| A wrong number of tracks is not told. | `a_missing_end_or_a_wrong_number_of_tracks_is_told_and_the_notes_are_read` |
| A number may have five bytes. | `a_damaged_file_says_where` |
| A wrong value is reported one byte too late. | the same |
| The end of a track is lost. | `every_kind_of_event_is_read_from_bytes_made_by_hand` |

## `src/write.rs`

| The fault | Seen by |
| --- | --- |
| The text in a very long rest does not end the running status. | `a_very_long_rest_is_written_too` |
| A note of velocity 0 is written. | `a_song_that_cannot_be_written_says_which_event` |
| A channel above 15 is written. | the same |
| A meta event does not end the running status. | `songs_made_by_chance_come_back_as_they_were` |
| The end of a track is written at its last event. | `a_very_long_rest_is_written_too` |
| A meter with the numerator 0 is written. | `a_song_that_cannot_be_written_says_which_event` |

## `src/notes.rs`

| The fault | Seen by |
| --- | --- |
| An end belongs to the note that started last. | `of_equal_notes_that_overlap_the_first_to_start_is_the_first_to_end` |
| A note that nothing ends stops at the last event. | `a_note_that_nothing_ends_is_held_to_the_end_and_counted` |
| The end of a note of no length comes before its start. | `notes_made_by_chance_come_back_with_the_same_starts_and_ends` |
| New notes do not move the end of the track. | `new_notes_come_after_what_is_on_their_tick` |
| An end with no note is not counted. | `a_note_that_nothing_ends_is_held_to_the_end_and_counted` |

## Not noticed

| The fault | Why |
| --- | --- |
| A rest of exactly the longest step gets one empty text more. | The file is right, and four bytes longer. |
| A track name that is longer than a number can say is written. | The test would need a name of 268 MB. |
