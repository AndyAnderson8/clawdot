import type { JSX } from "preact";

/** What a media source is for, shown on both the Media page and in its settings. */
const KINDS: { id: string; name: string; what: string }[] = [
  { id: "music", name: "Music", what: "Songs, albums and playlists from a music service." },
  { id: "podcasts", name: "Podcasts", what: "Shows and episodes, with the place you stopped remembered." },
  { id: "radio", name: "Radio", what: "Internet radio stations by name." },
];

/** Playing music, podcasts and radio. Nothing here can play yet, and the page says so instead of showing controls
 *  that would do nothing. */
export function Media(): JSX.Element {
  return (
    <div class="page">
      <header class="pagehead">
        <h2>Media</h2>
        <p>Music, podcasts and radio.</p>
      </header>
      <div class="stack">
        <section class="card" id="mediacard">
          <h3>Music, podcasts and radio</h3>
          <div class="blank">
            <span class="fico" aria-hidden="true">
              <svg class="ico" viewBox="0 0 24 24">
                <path d="M9 18V5l12-2v13M9 18a3 3 0 1 1-6 0 3 3 0 0 1 6 0Zm12-2a3 3 0 1 1-6 0 3 3 0 0 1 6 0Z" />
              </svg>
            </span>
            <h3>Nothing to play yet</h3>
            <p class="mut">
              Choose where your music, podcasts and radio come from, and you will be able to start them here or by
              voice.
            </p>
            <a class="btn" id="mediasettings" href="#/settings/media">
              Set up media providers
            </a>
          </div>
        </section>
      </div>
    </div>
  );
}

/** Settings, Media: where the providers will be chosen. The choices are shown but cannot be used yet. */
export function MediaSettings(): JSX.Element {
  return (
    <section class="card" id="mediaproviders">
      <h3>Media providers</h3>
      <p class="mut">
        A provider is the service your music, podcasts or radio come from. Choosing one is not possible yet: these
        choices open up when ClawDot can play media.
      </p>
      {KINDS.map((k) => (
        <div class="srow" key={k.id}>
          <div class="slabel">
            <label for={"media-" + k.id}>{k.name}</label>
            <p class="mut">{k.what}</p>
          </div>
          <div class="sctl">
            <select id={"media-" + k.id} disabled>
              <option>Not set up</option>
            </select>
          </div>
        </div>
      ))}
    </section>
  );
}
