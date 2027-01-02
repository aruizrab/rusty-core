// What the events of a run mean for the picture: its steps, the state after each of them, and what
// to say about it. docs/datasets.md describes the events. Nothing here touches the page.

/** Names of messages between phone and core (TS 24.501 §9.7), which a protected message has inside. */
const NAS = {
  0x41: "Registration request",
  0x42: "Registration accept",
  0x43: "Registration complete",
  0x44: "Registration reject",
  0x4c: "Service request",
  0x4d: "Service reject",
  0x4e: "Service accept",
  0x54: "Configuration update command",
  0x5e: "Security mode complete",
  0x67: "UL NAS transport",
  0x68: "DL NAS transport",
};

/** What a phone and its gNB say to each other apart from messages for the core. */
const RADIO = {
  Data: "User packet",
  HearsBetter: "Another gNB is stronger",
  HandOver: "Go to the other gNB",
  Arrive: "Arrived",
  Arrived: "Welcome",
  Release: "Connection released",
  Reject: "Connection refused",
};

/** Messages without an effect that a visitor could see, unless a fault strikes them. */
const HIDDEN = /Heartbeat|^(Listen|StopListening|N2Lost)$/;

const ACRONYMS = /\b(ng|nas|ue|pdu|sm|amf|smf|dl|ul|n1|n2)\b/gi;

/** Turns `NgSetupRequest` into `NG setup request`. */
function words(name) {
  const text = name.replace(/([a-z0-9])([A-Z])/g, "$1 $2").toLowerCase();
  return (text[0].toUpperCase() + text.slice(1)).replace(ACRONYMS, (word) => word.toUpperCase());
}

/** How a node is called in text: `AMF`, but `gnb-1`. */
export function title(node) {
  if (node === "phone-1") return "phone";
  return /^(amf|ausf|udm|smf|upf)$/.test(node) ? node.toUpperCase() : node;
}

/** The same at the start of a sentence. */
const subject = (node) => (node.startsWith("gnb") ? node : `The ${title(node)}`);

function nameOf({ interface: on, name, octets }) {
  if (on === "radio") return RADIO[name] ?? words(name);
  if ((on === "n3" || on === "n9") && name === "Data") return "User packet in a tunnel";
  if (on === "n6") return "User packet";
  if (name) return words(name);
  // Seven octets protect the message, and inside are two more before its type (TS 24.501 §9.1.1).
  return NAS[octets?.[9]] ?? "Protected message";
}

/**
 * What a node sends again when one of its timers runs out, by the name of the timer. With the others,
 * and with other messages, it gives up instead. `Unanswered` repeats any message on N4.
 */
const REPEATS = {
  RetrySetup: "NG setup request",
  XnSetup: "Xn setup request",
  PathSwitch: "Path switch request",
  Identity: "Downlink NAS transport",
  Authentication: "Downlink NAS transport",
  Accept: "Downlink NAS transport",
  Removal: "Downlink NAS transport",
  Release: "UE context release command",
  SessionAnswer: "UL NAS transport",
  ShortPause: "Registration request",
};

const isRepeating = (timer, message) =>
  timer?.kind === "timer_expired" && (timer.name === "Unanswered" || REPEATS[timer.name] === message);

const seconds = (time) => `${(time / 1e9).toFixed(1)} s`;

/** What to say when a node reports something: a text, or nothing. `address` is that of the phone, if it has one. */
const SAYINGS = {
  "gnb SetupComplete": ({ node }) => `${node} is connected to the AMF.`,
  "gnb XnSetUp": () => "The two gNBs are connected to each other.",
  "gnb AmfLost": ({ node }) => `${node} lost the AMF.`,
  "gnb HandoverRequested": ({ node }) => `The phone hears the other gNB better, so ${node} hands it over.`,
  "gnb PhoneRejected": ({ node }) => `${node} turns the phone away, because it has no AMF.`,
  "smf Associated": () => "The SMF controls the UPF.",
  "amf RegistrationRequested": () => "The phone asks to register. The AMF first checks who it is.",
  "amf PathSwitched": ({ address }) => address && "The core now sends the packets of the phone to the new gNB. It keeps its data session.",
  "phone NetworkAuthenticated": () => "The phone has checked that the network is real, and now proves who it is.",
  "phone Secured": () => "From now on, messages of the phone are protected against changes.",
  "phone Registered": () => "The phone is registered.",
  "phone SessionOpened": ({ data }) => `The phone has a data session, with the address ${data?.address?.V4}.`,
  "phone BurstSent": () => "The phone sends a packet to a host on the internet.",
  "phone TrafficReceived": () => "The answer is back at the phone.",
  "phone HandedOver": () => "The phone moves to the other gNB.",
  "phone ServiceAccepted": () => "The phone is connected again.",
};

/** The same for what went wrong. */
const TROUBLES = {
  "phone ServiceRejected": () => "The AMF does not serve the phone any more. It has to register again.",
  "phone RegistrationFailed": () => "The registration failed.",
  "phone WillRetry": ({ data }) => `The phone will try again in ${data?.after?.secs ?? "some"} seconds.`,
  "phone WillOpenAgain": ({ data }) => `The phone will ask for a data session again in ${data?.after?.secs ?? "some"} seconds.`,
  "phone SessionNotOpened": () => "The data session did not open.",
  "phone SessionClosed": () => "The data session of the phone is gone, so it cannot send anything.",
  "phone Disconnected": () => "The phone lost its connection.",
  "phone NotArrived": () => "The new gNB did not answer, so the phone lost its connection.",
  "phone BurstNotSent": () => "The phone wants to send a packet, but cannot.",
  "gnb TunnelLost": () => "The UPF does not know the data session any more.",
};

const kindOf = (node) => node.replace(/-\d+$/, "");

export class Run {
  /** @param {object[]} events All events of a run, in their order. */
  constructor(events) {
    this.events = events;
    /**
     * What is played one after the other. Each step has the `index` of its event, `time`, `says`
     * and `trouble`, and a `kind`: a "message", with `from`, `to`, `on`, `name` and `lost`, a
     * "fault" or a "report" at a `node`. What went wrong at the moment of a message is in `wrong`, with its
     * `node` and `text`.
     */
    this.steps = [];
    const byId = new Map(events.map((event) => [event.id, event]));
    const isDropped = ({ kind, name }) => kind === "fault" && name === "Dropped";
    const dropped = new Set(events.filter(isDropped).map(({ cause }) => cause));
    const sent = new Set();
    let address;
    for (const [index, event] of events.entries()) {
      const { kind, time, node, name } = event;
      const last = this.steps.at(-1);
      if (kind === "sent" && event.interface !== "command" && (!HIDDEN.test(name) || dropped.has(event.id))) {
        // A phone says this several times a second for as long as it is true.
        if (name === "HearsBetter" && last?.name === RADIO.HearsBetter) continue;
        const step = { kind: "message", index, time, from: node, to: event.peer, on: event.interface };
        Object.assign(step, { name: nameOf(event), octets: event.octets, says: [], id: event.id });
        const same = [node, event.peer, step.name].join();
        const isRepeated = isRepeating(byId.get(event.cause), step.name) && sent.has(same);
        if (isRepeated && event.interface !== "radio") {
          step.says.push(`${subject(node)} waited long enough, and sends this again.`);
        }
        sent.add(same);
        this.steps.push(step);
      } else if (kind === "fault" && name === "Restarted") {
        const says = [`${subject(node)} restarts and forgets everything.`];
        this.steps.push({ kind: "fault", index, time, node, says, trouble: true });
      } else if (isDropped(event) || kind === "lost") {
        const step = this.steps.findLast(({ id }) => id === event.cause);
        if (step && !step.lost) Object.assign(step, { lost: true, trouble: true, says: ["This message is lost."] });
      } else if (kind === "reported") {
        const key = `${kindOf(node)} ${name}`;
        if (key === "phone SessionOpened") address = event.data?.address?.V4;
        if (key === "phone SessionClosed") address = undefined;
        const text = (SAYINGS[key] ?? TROUBLES[key])?.({ ...event, address });
        if (!text) continue;
        const trouble = key in TROUBLES;
        // Without a message at that moment, it is a step of its own.
        if (!last || time > last.time) this.steps.push({ kind: "report", index, time, node, says: [text], trouble });
        else if (!last.says.includes(text)) {
          last.says.push(text);
          if (trouble) Object.assign(last, { trouble, wrong: [...(last.wrong ?? []), { node, text }] });
        }
      }
    }
  }

  /** The state after a number of steps: what each node is and knows. */
  stateAfter(count) {
    const phone = { state: "off", address: undefined, gnb: "gnb-1", place: 0 };
    const state = { phone, ready: new Set(), xn: false, n4: false, registered: 0, sessions: new Set() };
    if (count === 0) return state;
    // Up to the event before the next step, because what nodes report comes after what they send.
    const until = this.steps[count]?.index ?? this.events.length;
    const names = new Map();
    for (const { kind, node, name, data } of this.events.slice(0, until)) {
      if (kind === "started") names.set(data?.number, node);
      if (kind === "fault" && name === "Restarted") {
        state.ready.delete(node);
        if (node === "amf") state.registered = 0;
        if (node === "upf") state.sessions.clear();
      }
      if (kind !== "reported") continue;
      switch (`${kindOf(node)} ${name}`) {
        case "gnb SetupComplete": state.ready.add(node); break;
        case "gnb AmfLost": state.ready.delete(node); break;
        case "gnb XnSetUp": state.xn = true; break;
        case "smf Associated": state.n4 = true; break;
        case "amf RegisteredPhones": state.registered = data; break;
        case "upf SessionEstablished": state.sessions.add(data); break;
        case "upf SessionDeleted": state.sessions.delete(data); break;
        case "upf AssociationEnded": state.sessions.clear(); break;
        case "phone Measured":
          // In centimeters. The gNBs are 600 m apart.
          phone.place = Math.min(1, Math.max(0, data.position.x / 60_000));
          phone.gnb = names.get(data.gnb) ?? phone.gnb;
          break;
        case "phone HandedOver": phone.gnb = names.get(data.to) ?? phone.gnb; break;
        case "phone Registered": phone.state = "registered"; break;
        case "phone Deregistered":
        case "phone RegistrationFailed": phone.state = "not registered"; break;
        case "phone SessionOpened": phone.address = data.address?.V4; break;
        case "phone SessionClosed": phone.address = undefined; break;
      }
    }
    return state;
  }

  /** How the run ended, in a sentence. */
  get ending() {
    const { phone } = this.stateAfter(this.steps.length);
    const count = (name) => this.events.filter((event) => event.node === "phone-1" && event.name === name).length;
    const sent = count("BurstSent");
    const packets = sent === 0 ? "it sent no packet" : `${count("TrafficReceived")} of ${sent} packets were answered`;
    if (phone.state !== "registered") return `The run is over. The phone is not registered, and ${packets}.`;
    const session = phone.address ? "registered, with a data session" : "registered, but without a data session";
    return `The run is over. The phone is ${session}, and ${packets}.`;
  }

  /** How much time passes before a step without anything to see, as text, or nothing. */
  silenceBefore(number) {
    const passed = this.steps[number].time - (this.steps[number - 1]?.time ?? 0);
    return passed >= 5e7 ? `${seconds(passed)} pass` : undefined;
  }
}
