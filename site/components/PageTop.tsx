import { Crumbs } from "./Bits";

export function PageTop({
  crumbs,
  md,
  mark,
  illustration,
  list,
  children,
}: {
  crumbs?: [string, string][];
  md?: boolean;
  mark?: React.ReactNode;
  illustration?: React.ReactNode;
  list?: React.ReactNode;
  children: React.ReactNode;
}) {
  return (
    <section className="pt">
      <div className="wrap">
        {crumbs && <Crumbs items={crumbs} md={md} />}
        <div className={mark ? "pt-grid" : "pt-grid solo"}>
          <div className="pagehead">{children}</div>
          {illustration}
          {mark && (
            <div className="pt-fig">
              <div className="pt-mark">{mark}</div>
            </div>
          )}
        </div>
        {list}
      </div>
    </section>
  );
}
