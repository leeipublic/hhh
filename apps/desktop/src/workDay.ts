// Whether edit_history will accept `day` as the work date of an imported
// record. Mirrors the Rust checks exactly: edit_history rejects a day that is
// not 10 characters (crates/core/src/lineage.rs), and validate_record
// (crates/core/src/contract.rs) rejects `date > analyzed_at[..date.len()]`.
//
// Both sides compare the stored strings as they are, with no time zone
// conversion: `analyzed_at` keeps the device offset at analysis time, while
// `file_day` is the UTC calendar day of the file's modification time and
// `embedded_day` keeps the editor's own offset. So "later" means later than
// the analysis date printed in the record, not later than today on this
// device. The strings are ASCII, so JavaScript's UTF-16 comparison orders them
// the same way as Rust's byte comparison. A record without `analyzed_at` has
// no upper bound.
export function acceptsWorkDay(day: string, analyzedAt?: string | null) {
  if (day.length !== 10) return false;
  return !analyzedAt || !(day > analyzedAt.slice(0, day.length));
}
