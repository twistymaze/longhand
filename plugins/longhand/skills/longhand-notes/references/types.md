# Note types

A note has one note type. General is the built-in type: a note of General is directly in the storage folder. Each other type is a type folder in the storage folder, with the name of the type. The position of the note folder decides the type.

The shared settings also have a list of the types (`note_types` in `settings.json`), in the order that Settings shows them. The effective type list is that list plus each type folder that holds a note. Also see `settings.md` for `default_note_type` and `note_type_prompts`.

## Save type settings

Use one object per type in `note_type_definitions`. Include `{"name":"General"}` once for the built-in type. A folder named General cannot use its choices. Each other object has a valid `name`. Omit `prompt_id` for the default final prompt, `live_summary` to inherit the Recording switch, and `live_prompt_id` for Default. Set `live_summary` to `true` or `false` to override the switch.

Default (omitted or null `live_prompt_id`) follows `default_live_prompt_id` in Recording. Set `live_prompt_id` to `""` for Same as final. This uses the type’s effective final prompt. A nonempty ID selects that prompt even if it matches Recording. Preserve the ID when Recording changes. Older builds use the final prompt for Default and can lose a live choice on rename.

When you edit types, read the latest file. Use `note_types` and `note_type_prompts` for names and final choices if an older build changed them or the objects are absent. Include valid types from note folders and keep their prompt choices. Keep other properties for matching names. If you cannot interpret an object, stop before writing it. Save the objects, `note_types` (all names except General), `note_type_prompts` (each explicit final choice) and any change to `default_note_type` together. Do not migrate on a read.

## Type names

A type name:

- is not empty, and is not "General" in any case,
- does not start or end with a dot,
- has no control characters and none of `" * : < > ? / \ |`,
- is not a name that Windows uses for its own files (`CON`, `PRN`, `AUX`, `NUL`, `COM1` to `COM9`, `LPT1` to `LPT9`),
- has at most 120 characters,
- is not the name of a note folder.

Two type names that differ only in case or in spaces at the ends are one type.

## Change the type of a note

1. Make sure that the note is not busy, and make a snapshot.
2. Move the note folder into the type folder. Make the type folder first if it is not there. To change a note to General, move the note folder into the storage folder.
3. Keep the name of the note folder. If the type folder has a folder with that name, stop and tell the user.
4. Compare. `check.py` reads the move as a move of the same note.

## Add a type

1. Make a snapshot.
2. Add an object with only the new name. Save type settings as above.
3. Compare.

Longhand makes the type folder when the first note gets the type. You can also make it with the first move.

## Rename a type

1. Make sure that no note of the type is busy, and make a snapshot.
2. Rename the type folder.
3. Change the name on the object. For a merge, keep the target object and remove the source. Update `default_note_type` when it names the source. Save type settings as above.
4. Compare.

## Remove a type

1. Make sure that no note of the type is busy, and make a snapshot.
2. Move each note of the type to another type or to General. Then delete the empty type folder.
3. Remove the object. If `default_note_type` names the type, set it to `null` (General). Save type settings as above.
4. Compare.
