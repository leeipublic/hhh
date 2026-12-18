// Starts the app: reads this build's interface parts, then renders.
import "./shell";
import { Fragment } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import { loadSlots, SlotsContext } from "./slots";

const slots = await loadSlots();
const Root = slots.Root ?? Fragment;
createRoot(document.getElementById("root")!).render(
  <SlotsContext value={slots}>
    <Root>
      <App />
    </Root>
  </SlotsContext>,
);
