// Ready-made choices for the provider, so a person picks a name instead of typing an address. Every one speaks the
// OpenAI-style chat protocol except Anthropic, which ClawDot speaks natively. The key is pasted on the Assistant page.
export interface Provider {
  id: string;
  name: string;
  /** The address of the service; empty for "custom", where the person types it. */
  url: string;
  /** A sensible first model; empty when it depends on what the person has installed. */
  model: string;
  /** The environment variable that usually holds this service's key; empty for "custom", where the person names it. */
  keyEnv: string;
  note: string;
}

export const PROVIDERS: Provider[] = [
  {
    id: "openrouter",
    name: "OpenRouter",
    url: "https://openrouter.ai/api/v1",
    model: "openai/gpt-4o-mini",
    keyEnv: "OPENROUTER_API_KEY",
    note: "One account that reaches models from many makers.",
  },
  {
    id: "openai",
    name: "OpenAI",
    url: "https://api.openai.com/v1",
    model: "gpt-4o-mini",
    keyEnv: "OPENAI_API_KEY",
    note: "The makers of ChatGPT.",
  },
  {
    id: "anthropic",
    name: "Anthropic",
    url: "https://api.anthropic.com/v1",
    model: "claude-sonnet-5-5",
    keyEnv: "ANTHROPIC_API_KEY",
    note: "The makers of Claude. ClawDot speaks their own API, so the model keeps its reasoning between steps.",
  },
  {
    id: "custom",
    name: "Custom",
    url: "",
    model: "",
    keyEnv: "",
    note: "Any other service that speaks the OpenAI style of request, or a model you run yourself. You give its address.",
  },
];

/** Which provider an address belongs to; an empty address is "not chosen yet", anything unknown is "custom". */
export function providerFor(url: string): Provider | null {
  const trim = (x: string) => x.trim().replace(/\/+$/, "");
  const u = trim(url);
  if (!u) return null;
  for (const p of PROVIDERS) if (p.url !== "" && trim(p.url) === u) return p;
  return PROVIDERS.at(-1) ?? null;
}

/**
 * A service address in one spelling, for comparing two: trimmed, without trailing slashes, the scheme and host in lower
 * case. The device compares the same way (`secrets::service_id`).
 */
export function serviceId(url: string): string {
  const u = url.trim().replace(/\/+$/, "");
  const at = u.indexOf("://");
  if (at < 0) return u;
  const rest = u.slice(at + 3);
  const slash = rest.indexOf("/");
  const host = slash < 0 ? rest : rest.slice(0, slash);
  const path = slash < 0 ? "" : rest.slice(slash);
  return u.slice(0, at).toLowerCase() + "://" + host.toLowerCase() + path;
}

/** Whether two addresses name the same service. An empty address is no service. */
export function sameService(a: string, b: string): boolean {
  return a.trim() !== "" && serviceId(a) === serviceId(b);
}

/** What the device says about the language-model key: never the key itself. */
export interface KeyState {
  /** The saved service has a key to use (one pasted for it, or its environment variable). */
  key_present?: boolean;
  key_hint?: string | null;
  /** The service the pasted key was checked against; it is sent to that service only. */
  key_url?: string | null;
}

/**
 * Whether the device holds a key it may send to the service at `url` (saved or only chosen in the form): the key pasted
 * for that service, or, for the saved service, its key in any form. A key kept for another service never counts, so
 * the page never asks the device to send it there.
 */
export function keyUsable(llm: KeyState | undefined, savedUrl: string, url: string): boolean {
  if (!llm || !url.trim()) return false;
  if (llm.key_hint && sameService(llm.key_url ?? "", url)) return true;
  return llm.key_present === true && sameService(savedUrl, url);
}

/** The masked hint of the pasted key when it was pasted for the service at `url`, else empty. */
export function hintFor(llm: KeyState | undefined, url: string): string {
  return llm?.key_hint && sameService(llm.key_url ?? "", url) ? llm.key_hint : "";
}
