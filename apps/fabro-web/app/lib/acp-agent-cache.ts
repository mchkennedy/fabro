import type { AcpAgent, AcpAgentListResponse } from "@qltysh/fabro-api-client";

export function upsertAcpAgentInList(
  current: AcpAgentListResponse | undefined,
  agent: AcpAgent,
): AcpAgentListResponse | undefined {
  if (!current) return current;
  const index = current.data.findIndex((item) => item.id === agent.id);
  const data =
    index === -1
      ? [...current.data, agent]
      : current.data.map((item, i) => (i === index ? agent : item));
  return {
    ...current,
    data,
    meta: { ...current.meta, total: data.length },
  };
}

export function removeAcpAgentFromList(
  current: AcpAgentListResponse | undefined,
  id: string,
): AcpAgentListResponse | undefined {
  if (!current) return current;
  const data = current.data.filter((agent) => agent.id !== id);
  return {
    ...current,
    data,
    meta: { ...current.meta, total: data.length },
  };
}
