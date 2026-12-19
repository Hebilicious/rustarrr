---
name: unslop
description: "Edit prose a human reads, such as pull request bodies, issues, handoffs, commit messages, and docs, to remove AI writing tics. Use when writing or cleaning up any of them."
---

# Unslop

Write for a reader who has the diff or the product in front of them and wants
the facts. Scan the draft for the patterns below and rewrite; keep the meaning
and the tone the reader expects.

## Content

- **Superficial -ing phrases.** "highlighting...", "ensuring...", "reflecting...".
  Delete them, or say the concrete thing.
- **Vague attributions.** "Experts believe", "It is widely known". Name the
  source or delete.
- **Say what it does, not how it feels.** "keeps things snappy" becomes
  "renders the list in 40 ms". If a sentence cannot be restated as an
  instruction, a fact, or a number, cut it. If it could appear unchanged in
  another project's docs, it says nothing about this one.

## Language

- **AI vocabulary.** additionally, crucial, delve, enhance, fostering, intricate,
  landscape, pivotal, showcase, tapestry, testament, underscore, vibrant. Use the
  plain word.
- **Fancy "is".** "serves as", "stands as", "boasts". Write "is" or "has".
- **The plain word.** utilize, leverage, facilitate, numerous, in the event that
  become use, use, help, many, if.
- **"Not just X, but Y"** and forced groups of three. State the point with its
  natural count.
- **Synonym cycling.** Name a thing once and keep that name.
- **Abstract metaphor nouns.** substrate, vector, surface (for API), north star,
  flywheel, bedrock, gold-plating. Use the concrete word.
- **Mannered prose.** Aphorisms, figurative verbs ("rides along"), personified
  code ("the plan holds it"). Say it literally.

## Sentences

- **One idea per sentence.** Split any sentence the reader has to parse twice.
- **Active voice.** "The compiler validates queries", not "queries are
  validated", unless the actor is unknown or irrelevant.
- **Strong verbs over adverbs.** "significantly improves" becomes the measured
  delta.
- **Whole sentences.** Keep articles and verbs; spell out arrows and
  abbreviations. "Parser rejects bad date → exit 2" becomes "The parser rejects
  a bad date and exits with code 2."
- **Cut filler and hedging.** "In order to" becomes "to"; "could potentially
  possibly" becomes "may". Delete "It is important to note that".
- **No generic conclusions.** End on the last fact, not "This makes the system
  more robust."

## Formatting

- Sentence-case headings, straight quotes, no decorative emoji.
- Bold only what a skimming reader must not miss. A bold label that restates its
  line ("**Performance:** performance improved") becomes plain prose.
- Use commas, periods, or parentheses rather than em dashes, and a colon only to
  introduce a list or an example.

## Messages to the human

No chatbot phrases ("I hope this helps", "Great question", "Certainly") and no
sycophancy. Answer directly, give the evidence for each claim in the same
sentence, and label a guess as a guess.
