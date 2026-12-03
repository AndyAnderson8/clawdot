import { HELPERS } from "../page-helpers.ts";
import type { Ctx } from "../harness.ts";

export async function settingsGeneral(c: Ctx): Promise<void> {
  const { b, mock, open, eq, step } = c;
  await step("Settings: General says what the device is; the sections do not depend on its parts", async () => {
    await open("open", "#/settings/general");
    await b.until(`!!T.q('#hardwarecard dd')`, "the device card");
    await eq(
      `T.all('#panel .card h3').map((h) => h.textContent).slice(0, 2)`,
      ["Device", "This device"],
      "it is the second card of General",
    );
    await eq(`T.text('#hwboard')`, "Test Speaker", "the configured label names the device");
    await eq(`T.q('#hwunknown') === null`, true, "a configured device has no 'no preset' note");
    await eq(
      `T.all('#hwparts li')[0].querySelector('.badge').textContent`,
      "Set in configuration",
      "a part the configuration declared says so",
    );
    await eq(
      `T.all('#hwparts li')[2].querySelector('.badge').textContent`,
      "Found",
      "a part that was looked at says found",
    );
    await eq(`T.text('#hardwarecard').includes('486 MB')`, true, "its memory");
    await eq(
      `T.all('#hwparts li').map((l) => l.textContent.slice(0, 5) + ' ' + (l.querySelector('.badge')?.textContent ?? '')).length`,
      5,
      "each part is listed",
    );
    // a device with no configured preset is called by the model it gives itself, and the page says no preset is set
    mock.state["hwNoLabel"] = true;
    await b.goto(mock.url + "/api/auth");
    await b.goto(mock.url + "/#/settings/general");
    await b.ev(HELPERS);
    await b.until(`!!T.q('#hardwarecard dd')`, "the device card");
    await eq(`T.text('#hwboard')`, "Test Model 9", "no label: the model string");
    await eq(`!!T.q('#hwunknown')`, true, "no preset: it says so");
    mock.state["hwNoLabel"] = false;
    // a device with no lights lists the same sections: none of them depends on a part
    const sections = await b.ev(`T.all('.tabs a').map((a) => a.textContent).join(',')`);
    mock.state["hwLeds"] = false;
    await b.goto(mock.url + "/api/auth");
    await b.goto(mock.url + "/#/settings/general");
    await b.ev(HELPERS);
    await b.until(`!!T.q('#hardwarecard dd')`, "the device card");
    await eq(`T.all('.tabs a').map((a) => a.textContent).join(',')`, sections, "the same sections without lights");
    await eq(`T.q('#showall') === null`, true, "and no switch for settings the device cannot use");
    await eq(
      `T.all('.tabs a').some((a) => ['Lights', 'Home Assistant', 'Zigbee', 'Intercom'].includes(a.textContent))`,
      false,
      "and no page that only shows a picture or a plan",
    );
    mock.state["hwLeds"] = true;
  });
}
