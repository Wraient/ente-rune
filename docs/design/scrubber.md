# Scrubber thumb

`features/ente-feature-gallery/src/scrubber.rs` specifies the transition table as Rust.
`ThumbState` stores Hidden or Visible with an `InteractionState`: Resting, Pointed, or
Dragging with the pointer Inside/Outside. Overflow events preserve interaction; pointer events
while dragging preserve the grab. Release restores Pointed or Resting according to the pointer.
`thumb_step` returns opacity effects, and `ScrollLive` publishes them to Rune. `ThumbLook`
is the exhaustive Hidden/Resting/Active rendering projection. Rune owns the gesture origin.

Source: ente 82415ed, `web/apps/photos/src/components/date-scrubber/DateScrubber.tsx:115-180`.
The thumb remains active while dragging outside the strip. The existing runtime test exercises
dragging and back-to-top; focused event tests cover leaving the strip before release.
