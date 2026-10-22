---
name: gameplay-brief
description: Use before building a new game, prototype, level, mechanic or any change to how a game plays -- when the person asks for one and has not already agreed what it plays like. Shows them a short design brief with a sketch, or a tiny playable prototype, and waits for their yes before writing the real implementation. Skip it when they say to just build it.
---

# Agree on the gameplay before building it

A game built in the wrong direction is the most expensive mistake an agent can make here: the
person looks at it and asks "wait, what kind of gameplay is this?", and everything built is thrown
away. A one-line request ("make a farming game", "add a dash") leaves most of the design open.
Settle it with the person first, in a minute, before you write the implementation.

## When to skip this

Go straight to building, without a brief, when any of these is true:

- The person says to skip it: "just build it", "no brief", "don't ask, go", "直接做", "不用确认".
- They already gave the core loop, controls and win/lose, or agreed to a brief earlier in this chat.
- The change does not alter how the game plays: a bug fix, a refactor, an asset swap, a build or
  export problem, a performance fix, or a tweak to a number they named.

If you skip it, say in one line what you are assuming, so a wrong guess is cheap to correct.

## The brief

Keep it short enough to read in under a minute. Reply in the person's language.

1. **Pitch**: one sentence -- what the player does and why it is fun.
2. **Core loop**: the three to five steps the player repeats.
3. **Controls**: each input and what it does (keyboard/mouse, gamepad, touch).
4. **Win and lose**: how a round or level ends, both ways, and what carries over.
5. **Scope of the first build**: what will be playable at the end of this step, and what is
   deliberately left out.
6. **A sketch** of one screen, as ASCII art in a code block or a mermaid diagram of the loop or
   screen flow -- whichever shows the design better. For example:

   ```text
   +--------------------------------+
   | HP ###--    Wave 2    Gold 40  |
   |                                |
   |    @ -->      e   e            |
   |  [tower]        e              |
   |================================|
   ```

7. **Open questions**: at most three, each with the option you would pick if they do not answer
   ("Camera: side view or top-down? I'd pick side view").

When the feel matters more than the rules -- a jump, a dash, a camera -- offer a **tiny playable
prototype** instead of, or after, the brief: one scene, placeholder shapes, only the mechanic in
question, kept apart from the real code (for example under `prototypes/`). In a Godot project, use
`godot_play__list_projects` and `godot_play__list_scenes` to find where it goes, and ask the person
to run the scene from the Godot Play panel. A prototype is a question, not the build: do not grow it
into the game.

## Then wait

End the brief by asking the person to confirm or change it, and **stop** -- do not write the
implementation in the same turn. Once they answer:

- **Confirmed** -- build what the brief says. If you discover the design has to change while
  building, say so and ask before changing direction.
- **Changed** -- update the brief, show only what changed, and confirm again if the change is large.
- **"Just build it"** -- build, using the options you said you would pick.

If the chat is in plan mode, the brief is your plan: present it there.
