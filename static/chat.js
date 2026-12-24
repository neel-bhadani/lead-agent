const messages = document.getElementById("messages");
const typing = document.getElementById("typing");
const quick = document.getElementById("quick");
const statusText = document.getElementById("status");
const form = document.getElementById("form");
const input = document.getElementById("text");

const LINK = document.body.dataset.link; // this builder's chat, such as /c/demo-homes
const PROBLEM = "Couldn't connect. Please check your internet.";
let busy = false;

// --- Building the page ---------------------------------------------------
// Text is always set with textContent, which shows it as it is. Never use
// innerHTML here: it would run HTML that somebody typed.

function element(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text) node.textContent = text;
  return node;
}

// A button that needs the server, so it is off while a reply is on its way.
function sendButton(label, className, onClick) {
  const button = element("button", className, label);
  button.type = "button";
  button.dataset.sends = "";
  button.disabled = busy;
  button.addEventListener("click", onClick);
  return button;
}

function addDifferences(box, card) {
  if (!card.differences?.length) return;
  box.append(element("p", "differs", "Not an exact match"));
  const list = element("ul", "differences");
  for (const difference of card.differences) list.append(element("li", "", difference));
  box.append(list);
}

function featureList(features) {
  const list = element("ul", "features");
  for (const feature of features) list.append(element("li", "", feature));
  return list;
}

// A project with the unit types that fit.
function projectCard(card) {
  const box = element("article", "card glass project");
  box.append(
    element("h2", "", card.name),
    element("p", "muted", card.area),
    element("p", "", [card.kind, card.stage].filter(Boolean).join(", ")),
  );
  if (card.possession) box.append(element("p", "", `Possession: ${card.possession}`));
  const list = element("ul", "units");
  for (const unit of card.units) {
    const row = element("li");
    row.append(element("p", "unit-name", unit.name + (unit.size ? `, ${unit.size}` : "")));
    row.append(element("p", "price", unit.price));
    if (unit.left) row.append(element("p", "muted", unit.left));
    if (unit.features?.length) row.append(featureList(unit.features));
    list.append(row);
  }
  box.append(list);
  if (card.more) box.append(element("p", "muted", `And ${card.more} more unit types`));
  addDifferences(box, card);
  return box;
}

// Only in chats from before projects had unit types.
function propertyCard(card) {
  const box = element("article", "card glass");
  box.append(
    element("h2", "", card.name),
    element("p", "muted", card.area),
    element("p", "", [card.bhk, card.kind].filter(Boolean).join(" ") + (card.size ? `, ${card.size}` : "")),
    element("p", "price", card.price),
  );
  if (card.possession) box.append(element("p", "", `Possession: ${card.possession}`));
  if (card.features?.length) box.append(featureList(card.features));
  addDifferences(box, card);
  return box;
}

function visitCard(card) {
  const box = element("article", "card glass visit");
  const unit = card.unit ? ` (${card.unit})` : "";
  const buttons = element("div", "buttons");
  buttons.append(
    sendButton("Confirm", "button main", () =>
      send(`Yes, please book my visit to ${card.project_name}${unit} on ${card.date} at ${card.time}.`)),
    sendButton("Change", "button", () =>
      send(`I want to change my visit to ${card.project_name}.`)),
  );
  box.append(
    element("p", "muted", "Site visit"),
    element("h2", "", card.project_name),
    ...(card.unit ? [element("p", "", card.unit)] : []),
    element("p", "", card.date),
    element("p", "", card.time),
    element("p", "waiting badge attention", "Not booked yet"),
    buttons,
  );
  return box;
}

function addMessage({ from, text, time, cards = [] }) {
  const box = element("div", `message ${from}`);
  box.append(element("p", "bubble", text));
  if (cards.length) {
    const list = element("div", "cards");
    for (const card of cards) {
      if (card.card === "project") list.append(projectCard(card));
      if (card.card === "property") list.append(propertyCard(card));
      if (card.card === "pending_visit") list.append(visitCard(card));
    }
    box.append(list);
  }
  box.append(element("time", "", time));
  messages.append(box);
  scrollDown();
  return box;
}

// Only the newest visit card can still be confirmed, and only while it waits.
function updateVisitCards(pending) {
  const cards = [...messages.querySelectorAll(".visit")];
  cards.forEach((card, i) => {
    const active = pending && i === cards.length - 1;
    card.querySelector(".waiting").hidden = !active;
    card.querySelector(".buttons").hidden = !active;
  });
}

function showFailed(box, id, text, reason) {
  box.querySelector(".failed")?.remove();
  const note = element("div", "failed");
  note.setAttribute("role", "alert");
  note.append(
    element("span", "", reason),
    sendButton("Try again", "link", () => deliver(box, id, text)),
  );
  box.append(note);
}

function scrollDown() {
  messages.scrollTop = messages.scrollHeight;
}

function setBusy(value) {
  busy = value;
  typing.hidden = !busy;
  document.getElementById("send").disabled = busy;
  for (const button of document.querySelectorAll("[data-sends], [data-text]")) {
    button.disabled = busy;
  }
  scrollDown();
}

function setOnline(online) {
  statusText.textContent = online ? "Online" : "Offline";
  statusText.classList.toggle("good", online);
  statusText.classList.toggle("bad", !online);
}

// --- Talking to the server -----------------------------------------------

// Returns the server's JSON. Throws an Error with a friendly message.
async function call(method, path, body) {
  let response;
  let data = {};
  try {
    response = await fetch(LINK + path, {
      method,
      headers: body ? { "Content-Type": "application/json" } : {},
      body: body ? JSON.stringify(body) : undefined,
    });
    if (response.status !== 204) data = await response.json();
  } catch {
    setOnline(false);
    throw new Error(PROBLEM);
  }
  setOnline(true);
  // The chat was closed meanwhile. The page then says so, or shows the contact form.
  if (data.reload) location.reload();
  if (!response.ok) throw new Error(data.error || PROBLEM);
  return data;
}

function indiaTime() {
  return new Date().toLocaleTimeString("en-GB", {
    hour: "2-digit", minute: "2-digit", timeZone: "Asia/Kolkata",
  });
}

function send(text) {
  text = text.trim();
  if (!text || busy) return false;
  quick.hidden = true;
  // The id lets the server recognise a retry, so nothing is saved twice.
  const id = crypto.randomUUID();
  deliver(addMessage({ from: "buyer", text, time: indiaTime() }), id, text);
  return true;
}

async function deliver(box, id, text) {
  if (busy) return;
  box.querySelector(".failed")?.remove();
  setBusy(true);
  try {
    await call("POST", "/session", { ad: document.body.dataset.ad || "" }); // gives a new browser its cookie
    const { reply, pending } = await call("POST", "/messages", { id, text });
    setBusy(false);
    addMessage({ from: "ai", ...reply });
    updateVisitCards(pending);
  } catch (error) {
    setBusy(false);
    showFailed(box, id, text, error.message);
    box.scrollIntoView({ block: "nearest" });
  }
}

// The project of the ad that the buyer opened, before anything else.
function showAdCard() {
  const { adCard } = document.body.dataset;
  if (!adCard) return null;
  const box = element("div", "message ai");
  const list = element("div", "cards");
  list.append(projectCard(JSON.parse(adCard)));
  box.append(list);
  messages.insertBefore(box, quick);
  return box;
}

// Show the earlier chat if this browser has one.
async function loadHistory() {
  const adCard = showAdCard();
  try {
    const data = await call("GET", "/messages");
    for (const message of data.messages) {
      const box = addMessage(message);
      if (message.from === "buyer" && !message.answered && message.id) {
        showFailed(box, message.id, message.text, "No reply yet.");
      }
    }
    // Somebody who comes back from a new ad sees its card below the old chat.
    if (adCard && data.messages.length && "adIsNew" in document.body.dataset) messages.append(adCard);
    updateVisitCards(data.pending);
    quick.hidden = data.messages.length > 0;
    scrollDown();
  } catch {
    quick.hidden = false; // the header already says Offline
  }
}

// --- Events --------------------------------------------------------------

form.addEventListener("submit", (event) => {
  event.preventDefault();
  if (send(input.value)) input.value = "";
  input.focus();
});

// Enter sends and Shift+Enter starts a new line. isComposing is true while
// choosing a word on a Hindi or other keyboard, when Enter must not send.
input.addEventListener("keydown", (event) => {
  if (event.key === "Enter" && !event.shiftKey && !event.isComposing) {
    event.preventDefault();
    form.requestSubmit();
  }
});

quick.addEventListener("click", (event) => {
  if (event.target.dataset.text) send(event.target.dataset.text);
});

window.addEventListener("offline", () => setOnline(false));
window.addEventListener("online", () => setOnline(true));
window.addEventListener("resize", scrollDown); // the phone's keyboard opened

// iPhones lay the keyboard over the page, so the chat must get smaller itself.
const view = window.visualViewport;
function fitAboveKeyboard() {
  if (view.scale > 1.01) return; // somebody zooms
  document.documentElement.style.setProperty("--view-height", `${view.height}px`);
  document.documentElement.style.setProperty("--view-top", `${view.offsetTop}px`);
}
view?.addEventListener("resize", () => { fitAboveKeyboard(); scrollDown(); });
view?.addEventListener("scroll", fitAboveKeyboard);

loadHistory();
