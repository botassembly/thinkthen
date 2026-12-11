# The parts of an experiment report the loop reads, in percent.
def pct: . * 1000 | round / 10;
.fit | {
  part: .scored_part,
  cases: .scored_cases,
  main: (.main.balanced_accuracy | pct),
  combined: (.combined.balanced_accuracy | pct),
  gain: (.paired_gain.balanced_accuracy
    | [.estimate, .interval_95[]] | map(pct)),
  recommendation,
  negligible: .negligible_weight
} + if .wrong then {wrong: (.wrong | length)} else {} end
