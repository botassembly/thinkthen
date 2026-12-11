import test from "node:test";
import assert from "node:assert/strict";
import { sdk } from "./support.js";

// Feature: a key path is TypeScript's spelling of a JSON pointer.
test("a key path and the JSON pointer it spells select the same field", async () => {
  const client = new sdk.Client({ backend: "stub" });
  const band = { low: 0.2, high: 0.8 };
  try {
    const row = await client.decide("Ready?", { "a/b~c": { "0": "same evidence" } }, { field: ["a/b~c", 0], threshold: band });
    const pointer = await client.decide("Ready?", { "a/b~c": { "0": "same evidence" } }, { field: "/a~1b~0c/0", threshold: band });
    assert.deepEqual(row, pointer);
  } finally { await client.close(); }
});

// Feature: conversion failures release client ownership on every terminal path.
test("conversion failure streams leave the client on consumption or disposal", async () => {
  const client = new sdk.Client({ backend: "stub" });
  let retained = 0;
  try {
    for (const terminal of ["next", "return", "toArray", Symbol.asyncDispose]) {
      const rows = client.decideStream(() => {}, ["body"]);
      if (terminal === "next" || terminal === "toArray") {
        await assert.rejects(rows[terminal](), sdk.UsageError);
      } else await rows[terminal]();
      rows.return = async () => { retained++; return { done: true }; };
    }
  } finally { await client.close(); }
  assert.equal(retained, 0);
});
