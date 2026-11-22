import { useAdopt } from "../../state/adopt";
import { Button, Dialog } from "../../ui";

/** "This organize was started on STUDIO-PC. Finish it here?" (see state/adopt.ts). */
export function AdoptConfirm() {
  const ask = useAdopt((s) => s.ask);
  return (
    <Dialog
      open={!!ask}
      onOpenChange={(o) => !o && ask?.answer(false)}
      size="sm"
      title={ask?.question ?? ""}
      description="Make sure Archivist isn’t still working on it on that computer. Nothing is lost either way."
      footer={
        <>
          <div className="spacer" />
          <Button variant="secondary" onClick={() => ask?.answer(false)}>
            Not now
          </Button>
          <Button variant="primary" autoFocus onClick={() => ask?.answer(true)}>
            Finish it here
          </Button>
        </>
      }
    >
      {null}
    </Dialog>
  );
}
