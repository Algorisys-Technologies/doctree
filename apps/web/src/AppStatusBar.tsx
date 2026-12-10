import { Link, StatusBar } from "@algorisys/zen-ui-solid";

/** The strip along the bottom of the app: who makes Doctree. */
export function AppStatusBar() {
  // The year now, not when this was built.
  const year = new Date().getFullYear();
  return (
    <StatusBar
      class="dt-statusbar"
      size="sm"
      variant="muted"
      items={[
        {
          id: "copyright",
          align: "end",
          priority: 10,
          label: (
            <span>
              © {year}{" "}
              <Link href="https://www.algorisys.com" external size="sm">
                Algorisys Technologies
              </Link>
            </span>
          ),
        },
      ]}
    />
  );
}
