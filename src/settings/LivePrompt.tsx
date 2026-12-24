import type { SummaryPromptEntry } from "../bindings";
import { fieldClass } from "./ui";

function promptName(name: string) {
  return /^(Same as final|Default(?: \(.*\))?|Unavailable prompt)$/i.test(name) ? `${name} (prompt)` : name;
}

// Recording has no parent. Only a type can inherit its choice.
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
  const inherited = shared !== undefined;
  const sharedName = prompts?.find((p) => p.id === shared)?.name;
  const fallback = shared ? (sharedName ? promptName(sharedName) : "Unavailable prompt") : "Same as final";
  const value = choice ? `id:${choice}` : inherited && choice === null ? "default" : "final";
  return (
    <select
      aria-label="Live prompt"
      className={`${fieldClass} w-[14rem]`}
      value={value}
      disabled={disabled || prompts === null}
      onChange={(event) => {
        const next = event.target.value;
        if (next === "final") onChoose(inherited ? "" : null);
        else onChoose(next === "default" ? null : next.slice(3));
      }}
    >
      {inherited && <option value="default">Default ({fallback})</option>}
      <option value="final">Same as final</option>
      {prompts?.map((p) => (
        <option key={p.id} value={`id:${p.id}`}>{promptName(p.name)}</option>
      ))}
      {choice && !prompts?.some((p) => p.id === choice) && <option value={value}>Unavailable prompt</option>}
    </select>
  );
}
