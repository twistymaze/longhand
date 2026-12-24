import type { SummaryPromptEntry } from "../bindings";
import { fieldClass } from "./ui";

export function promptLabels(prompts: SummaryPromptEntry[]) {
  const labels = new Map<string, string>();
  const names = new Set(prompts.map((p) => p.name.toLowerCase()));
  for (const { id, name } of prompts) {
    let label = name;
    if (/^(Same as final|Default(?: \(.*\))?|Unavailable prompt)$/i.test(name)) {
      label = `${name} (prompt)`;
      let suffix = 2;
      while (names.has(label.toLowerCase())) label = `${name} (prompt ${suffix++})`;
      names.add(label.toLowerCase());
    }
    labels.set(id, label);
  }
  return labels;
}

export function LivePrompt({
  prompts,
  choice,
  shared,
  disabled,
  onChoose,
}: {
  prompts: SummaryPromptEntry[] | null;
  choice: string | null;
  shared?: string | null;
  disabled: boolean;
  onChoose: (id: string | null) => void;
}) {
  const canInherit = shared !== undefined;
  const labels = promptLabels(prompts ?? []);
  const fallback = shared ? labels.get(shared) ?? "Unavailable prompt" : "Same as final";
  const value = choice ? `id:${choice}` : canInherit && choice === null ? "default" : "final";
  return (
    <select
      aria-label={canInherit ? "Live prompt" : "Default live prompt"}
      className={`${fieldClass} w-[14rem]`}
      value={value}
      disabled={disabled || prompts === null}
      onChange={(event) => {
        const next = event.target.value;
        if (next === "final") onChoose(canInherit ? "" : null);
        else onChoose(next === "default" ? null : next.slice(3));
      }}
    >
      {canInherit && <option value="default">Default ({fallback})</option>}
      <option value="final">Same as final</option>
      {prompts?.map((p) => (
        <option key={p.id} value={`id:${p.id}`}>{labels.get(p.id)}</option>
      ))}
      {choice && !prompts?.some((p) => p.id === choice) && <option value={value}>Unavailable prompt</option>}
    </select>
  );
}
