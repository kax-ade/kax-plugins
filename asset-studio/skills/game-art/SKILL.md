---
name: game-art
description: Use when the user wants 2D game art made or changed -- a sprite, character, prop, tileset, environment or UI piece -- and the Asset Studio tools are available. Explains the order to call them in, how to write the prompt and spec, and how to wait for a generation.
---

# Making game art with Asset Studio

Asset Studio keeps generated art in **projects** in this chat's workspace. Every image is a
**version** of an **asset**, and every generation is an **operation** that runs in the background.

## The order

1. `list_projects` -- reuse a project that fits before making a new one. Only create one with
   `create_project` when none does, and name it for the game or the set of art, not the single image.
2. `get_project` -- read what is already there: earlier versions, their prompts, their sizes. Match a
   new asset to the existing ones' style.
3. `generate_image` for something new, or `edit_image` to change an existing version (pass its
   `versionId`; up to two `referenceVersionIds` keep a character or palette consistent).
4. `operation_status` -- a generation returns an operation at once and takes seconds to minutes.
   Poll it, a few seconds apart; **never start the same generation again** because it is slow.
   When it is `completed`, the new image is its `resultVersionId`. When it is `failed`, report the
   error rather than retrying blindly.
5. **Stay until it lands.** Keep polling every generation you started until it is `completed`,
   `failed`, `interrupted` or `cancelled` before you end your turn (report `interrupted` as a
   failure: the service restarted and that generation will never finish). Do not reply "it is
   generating" and stop: CADRE learns a generation's status only from your `operation_status`
   calls, so a turn that ends early leaves the person asking whether the image is done, and their
   background-tasks list shows it as stuck. If a generation is still running after about ten
   minutes, say so and stop polling.

`create_project`, `generate_image` and `edit_image` ask the person first, and the last two use a
paid image provider. Make each request count: one well-specified generation beats three vague ones.

## Writing the prompt

- Say **what** and **how it is used**: "a knight idle pose, side view, for a platformer".
- Set `spec` rather than describing it in words: `style` (`pixel` or `hd`), `assetType`
  (`character`, `prop`, `tileset`, `environment`, `ui`), and `transparent: true` for anything placed
  over a scene -- characters, props and UI almost always are.
- For pixel art, set `spec.pixelGrid` to the sprite's size (32, 48, 64, 96 or 128) and name any
  palette constraint ("16 colours") in the prompt.
- For a tileset, ask for tiles that repeat seamlessly and share one light direction.

## When it is done

Tell the person the project and the new version, what you asked for, and what you would change
next. If they want variations, edit the version they liked rather than generating from scratch.
