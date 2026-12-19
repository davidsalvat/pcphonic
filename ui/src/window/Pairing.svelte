<script lang="ts">
  /* The pairing code as the scene: one instruction and the QR of the uri, drawn offline in
     --text on the window background. The uri is a secret for a few minutes: never logged. */
  import { encode } from "uqr";
  import { t } from "../lib/i18n";

  let { uri }: { uri: string } = $props();

  /** One path of unit squares, one per dark module. */
  const qr = $derived.by(() => {
    const { data, size } = encode(uri, { ecc: "M", border: 0 });
    let d = "";
    data.forEach((row, y) =>
      row.forEach((dark, x) => {
        if (dark) d += `M${x} ${y}h1v1h-1z`;
      }),
    );
    return { d, size };
  });
</script>

<div class="pairing">
  <p>{t("pairing.scan")}</p>
  <svg
    class="code"
    viewBox="-4 -4 {qr.size + 8} {qr.size + 8}"
    role="img"
    aria-label={t("pairing.code")}
    shape-rendering="crispEdges"
  >
    <path d={qr.d} fill="var(--text)" />
  </svg>
</div>

<style>
  .pairing {
    position: absolute;
    inset: 0;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 18px;
    /* Keep clear of the title (bottom left) and the mic button (bottom right). */
    padding-bottom: 72px;
  }

  p {
    margin: 0;
    color: var(--text);
    font-size: 18px;
    font-weight: 500;
  }

  .code {
    display: block;
    width: 248px;
    height: 248px;
  }
</style>
