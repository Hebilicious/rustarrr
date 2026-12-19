#!/usr/bin/env nu
# Human-in-the-loop reproduction loop.
# Copy this file, edit the steps below, and run it.
# The agent runs the script; the user follows prompts in their terminal.
#
# Usage:
#   nu hitl-loop.template.nu
#
# Two helpers:
#   step "<instruction>"             → show instruction, wait for Enter
#   let var = (capture "<question>") → show question, read response
#
# At the end, captured values are printed as KEY=VALUE for the agent to parse.
#
# `capture` prints its value back to the terminal, where the agent reads it,
# so capture observations, and leave signing in to the user as a `step`.

def step [instruction: string] {
  print $"\n>>> ($instruction)"
  input "    [Enter when done] " | ignore
}

def capture [question: string] {
  print $"\n>>> ($question)"
  input "    > "
}

def main [] {
  # --- edit below ---------------------------------------------------------

  step "Open the app at http://localhost:3000 and sign in."

  let errored = (capture "Click the 'Export' button. Did it throw an error? (y/n)")

  let error_msg = (capture "Paste the error message (or 'none'):")

  # --- edit above ---------------------------------------------------------

  print "\n--- Captured ---"
  print $"ERRORED=($errored)"
  print $"ERROR_MSG=($error_msg)"
}
