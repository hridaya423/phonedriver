import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import { connect, type Phone } from "../src/index.js";

let phone: Phone;
before(async () => {
  phone = await connect();
});
after(() => phone.close());

test("signs in with a password nothing repeats", async () => {
  const secret = process.env.PD_TEST_SECRET ?? "correct-horse-battery";
  await phone.launch("dev.phonedriver.testbed", { restart: true });
  await phone.tap("Text");
  await phone.type("ada@example.com", { into: "Plain" });
  const typed = await phone.type(secret, { into: "Password", secret: true });
  const email = await phone.check("Plain", { equals: "ada@example.com" });
  assert.equal(email.value, "ada@example.com");
  assert.ok(!typed.text.includes(secret));
});
