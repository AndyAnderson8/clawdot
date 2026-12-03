# Quick start

From nothing to a speaker that answers, on a computer. A Raspberry Pi and an Echo Dot follow the same steps once ClawDot runs on them; for the Dot see the [trial guide](b0-techo5-trial-plan.md).

## What you need

- ClawDot (the `clawdot` program for your system).
- An account with a language-model service (OpenRouter, OpenAI, Anthropic, or a model on your own network) and its key.
- For voice, a speech-to-text and text-to-speech service. [Local speech](local-speech.md) shows a free one that runs on your own machine.

## 1. Start it

```
clawdot
```

It prints the address of the portal, by default `http://127.0.0.1:3335/`. To reach it from your phone, start it with `--listen 0.0.0.0:3335` and use the computer's network address.

The service's key is pasted into the portal in step 3 and kept on the device. If you would rather keep it out of the portal, put it in an environment variable when you start ClawDot, for example `OPENAI_API_KEY=your-key clawdot` (the presets look in `OPENROUTER_API_KEY`, `OPENAI_API_KEY` or `ANTHROPIC_API_KEY`).

## 2. Choose a password

Open the portal. The first time, it asks you to choose an admin password (at least 8 characters). Until you do, anyone on your private network who opens the page could, so do it straight away. There is no recovery code: if you forget the password, hold the speaker's action button for 10 seconds, or run `clawdot --reset-admin` on a computer ([forgotten password](forgot-password.md)).

## 3. Choose who answers

Settings, Assistant, "Provider and model". Choose your service under Provider: ClawDot fills in its address and a first model. Paste the service's key under API key and press Check key: ClawDot asks the service with it, keeps it only if it works, and from then on shows only its first and last few characters. Choose a model from the list, then press Save. Home stops showing "Language model not set" when it works.

A key is kept for the service it was checked with and is never sent to another one, so after switching to a different provider, paste that provider's key. If the key is in an environment variable with the preset's usual name instead, skip the key and press Save with the first model; the list of models appears once the provider is saved.

For any other service, or a model you run yourself (Ollama, for example), choose Custom: type its address and, if it needs a key, paste it or name the environment variable that holds it under Key variable. A service without a key gets no list of models until its address is saved, so type the model's name.

## 4. Hear it

Voice needs a speech service in the configuration file ([local speech](local-speech.md)). Once it is set, Settings, Voice, "Test the speaker" says a sentence out loud, and tells you plainly if something is missing and where to fix it.

## 5. Make it yours

- **Features** switches abilities on or off: remember things, say the plan first, say what it is doing, check for updates, practice mode.
- **Clock** sets timers, alarms and reminders, or you can just ask.
- **Settings, Inputs** lets other programs send events the speaker reads out; **Tools** and **Skills** teach it new things.

## Keeping it up to date

ClawDot looks for a newer version about once a day and shows it on Home. Settings, About, Updates shows what is new and installs it when you confirm ([updates](updates.md)). Settings, About also saves your settings as a file to move to another device.
