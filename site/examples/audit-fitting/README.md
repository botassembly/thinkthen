# Offline fitting examples

Run the [audit fitting examples](../../../docs/surfaces/bash.md#fit-a-threshold-on-reviewed-answers) from this directory. They use the same 32 BANKING77 messages, with 16 reserved for the held-out check. The sample includes messages near the original decision bar to make the effect of moving it visible. Use a representative held-out set when choosing settings for your own data.

The message text and labels come from [BANKING77, PolyAI](https://github.com/PolyAI-LDN/task-specific-datasets/tree/master/banking_data), described by Iñigo Casanueva, Tadas Temčinas, Daniela Gerz, Matthew Henderson, and Ivan Vulić in *Efficient Intent Detection with Dual Sentence Encoders*. BANKING77 is licensed under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). The original intent labels were grouped into ATM and cash withdrawal versus other intents. The fixture keeps the saved Jev answers and probabilities, with split prefixes added to the IDs.

The saved results came from the moving alias `jev-latest`. The exact upstream revision was not recorded. `audit-fixture-1.0.0` identifies this frozen set of predictions for the offline examples.
