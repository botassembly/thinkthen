# ThinkThen for TypeScript

The `thinkthen` npm package gives TypeScript and JavaScript ten functions that answer questions about text. Its guide is [docs/surfaces/typescript.md](../../docs/surfaces/typescript.md). The README published with the npm package is that guide followed by the text below, written by `scripts/package_readme.py`.

## More examples

The [complete guide](https://github.com/botassembly/thinkthen/blob/main/docs/surfaces/typescript.md) is the tested reference for this SDK. [Recorded examples](https://thinkthen.dev/sdks/typescript/) show real backend answers.

## JavaScript quickstart

The first example also runs unchanged as `first.mjs` with Node.js:

```js
import * as tt from "thinkthen";

const isRefund = await tt.decide("Does the customer request a refund?", "Please refund my order.");

if (isRefund.answer) {
  console.log("refund queue");
} else {
  console.log("inbox");
}
```
