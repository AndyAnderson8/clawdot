import assert from "node:assert/strict";
import { test } from "node:test";
import { hintFor, keyUsable, PROVIDERS, providerFor, sameService, serviceId } from "../../src/providers.ts";

test("a known address is its provider, with or without a trailing slash", () => {
  assert.equal(providerFor("https://openrouter.ai/api/v1")?.id, "openrouter");
  assert.equal(providerFor("https://api.openai.com/v1/")?.id, "openai");
  assert.equal(providerFor("  https://api.anthropic.com/v1  ")?.id, "anthropic");
});

test("nothing chosen is not a provider, and an unknown address is something else", () => {
  assert.equal(providerFor(""), null);
  assert.equal(providerFor("   "), null);
  assert.equal(providerFor("https://llm.example/v1")?.id, "custom");
  assert.equal(providerFor("https://")?.id, "custom");
});

test("every preset uses a secure address", () => {
  for (const p of PROVIDERS) {
    if (p.url) assert.ok(p.url.startsWith("https://") || p.id === "local", p.id + " uses a secure address");
  }
  assert.equal(PROVIDERS.at(-1)?.id, "custom", "something else comes last");
});

test("every preset names the variable that usually holds its key; custom leaves it to the person", () => {
  const env = Object.fromEntries(PROVIDERS.map((p) => [p.id, p.keyEnv]));
  assert.deepEqual(env, {
    openrouter: "OPENROUTER_API_KEY",
    openai: "OPENAI_API_KEY",
    anthropic: "ANTHROPIC_API_KEY",
    custom: "",
  });
});

// REQ-CFG-082: the same comparison as the device's `secrets::service_id`.
test("two spellings of one address are one service; anything else is another", () => {
  assert.equal(serviceId(" HTTPS://OpenRouter.AI/api/v1// "), "https://openrouter.ai/api/v1");
  assert.ok(sameService("https://openrouter.ai/api/v1", "https://OPENROUTER.ai/api/v1/"));
  assert.ok(!sameService("https://openrouter.ai/api/v1", "https://api.openai.com/v1"));
  assert.ok(!sameService("https://openrouter.ai/api/v1", "https://openrouter.ai.evil/api/v1"));
  assert.ok(!sameService("https://x.example/V1", "https://x.example/v1"), "the path keeps its case");
  assert.ok(!sameService("", ""), "no address is no service");
});

// REQ-CFG-082: the page never asks the device to send a key to a service it was not kept for.
test("a key counts only for the service it was kept for", () => {
  const or = "https://openrouter.ai/api/v1";
  const oa = "https://api.openai.com/v1";
  const pasted = { key_present: true, key_hint: "sk-or-…c9f2", key_url: or };
  assert.ok(keyUsable(pasted, or, or), "the saved service with its own key");
  assert.ok(!keyUsable(pasted, or, oa), "another provider chosen but not saved: no key for it");
  assert.equal(hintFor(pasted, oa), "", "and its hint is not shown there");
  assert.equal(hintFor(pasted, or + "/"), "sk-or-…c9f2");
  const forNext = { key_present: false, key_hint: "sk-pr…0123", key_url: oa };
  assert.ok(keyUsable(forNext, or, oa), "a key checked for the next provider, before it is saved");
  assert.ok(!keyUsable(forNext, or, or), "is not the saved provider's");
  const fromEnv = { key_present: true, key_hint: null, key_url: null };
  assert.ok(keyUsable(fromEnv, or, or), "the environment variable serves the saved service");
  assert.ok(!keyUsable(fromEnv, or, oa), "and no other");
  assert.ok(!keyUsable(undefined, or, or));
  assert.ok(!keyUsable(pasted, or, ""), "no address chosen");
});
