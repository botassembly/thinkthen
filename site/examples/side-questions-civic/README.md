# Side questions on CIViC statements

Run the [side-question walkthrough](../../src/content/docs/how-tos/improve-a-weak-question-with-side-questions.mdx) from a copy of this folder. Every `thinkthen experiment` command in it replays offline from the saved answers.

- `statements.jsonl`: 240 clinical statements, each with its CIViC evidence ID as `id`, its source paper as `paper`, and its text. 180 come from 155 papers, at most two per paper; 60 come from 60 other papers, one each.
- `answers.jsonl`: the curator's direction for each statement, `true` for Supports and `false` for Does Not Support. Each part has a 60/40 mix: 108 and 72 in the 180, 36 and 24 in the 60.
- `held-out.json`: the 60 held-out IDs.
- `question.json`: the plain question.
- `plain.jsonl`: the plain question's saved answers for the 180 statements outside the held-out part.
- `round-1.json` to `round-4.json`: the four question lists, in the order they were run.
- `civic.experiment/`: the saved answers to every list, from `jev-1.14.0` on 2026-12-04. Beside each set, its `-source.json` file names the service that gave it and holds a hash of each statement it was asked about, so an edited statement is asked again.
- `usage.jsonl`: the request and token usage of the four steps that asked the model.
- `summary.jq`: the jq filter the walkthrough reads each report with.

The statements and directions come from [CIViC](https://civicdb.org), the Clinical Interpretation of Variants in Cancer knowledgebase, from its clinical evidence summaries of 1 November 2026. CIViC releases its data under [CC0 1.0](https://creativecommons.org/publicdomain/zero/1.0/). It is described by Griffith et al., *CIViC is a community knowledgebase for expert crowdsourcing the clinical interpretation of variants in cancer*, Nature Genetics 49, 170–174 (2017).
