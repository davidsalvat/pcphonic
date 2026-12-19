<script lang="ts">
  import { getBridge } from "./bridge";
  import Window from "./window/Window.svelte";

  const bridge = getBridge();
</script>

<Window {bridge} />
