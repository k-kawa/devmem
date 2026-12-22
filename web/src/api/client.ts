import type { Annotation, Category, Mode, Run } from "./types";

export class ApiError extends Error {}

/** Fetches JSON from the devmem API; non-2xx responses throw with the server's message. */
export async function request<T>(path: string, init?: RequestInit): Promise<T> {
  const res = await fetch(path, init);
  if (res.status === 204) return undefined as T;
  const body: unknown = await res.json().catch(() => ({}));
  if (!res.ok) {
    const message =
      typeof body === "object" && body !== null && "error" in body ? String(body.error) : res.statusText;
    throw new ApiError(message);
  }
  return body as T;
}

const json = (method: string, body: unknown): RequestInit => ({
  method,
  headers: { "content-type": "application/json" },
  body: JSON.stringify(body),
});

export const api = {
  createAnnotation: (note: string, category: Category, project: string | null) =>
    request<{ id: number }>("/api/annotations", json("POST", { note, category, project })),
  deleteAnnotation: (id: Annotation["id"]) =>
    request<void>(`/api/annotations/${id}`, { method: "DELETE" }),
  patchRun: (id: string, patch: { mode?: Mode; title?: string | null }) =>
    request<Run>(`/api/runs/${encodeURIComponent(id)}`, json("PATCH", patch)),
};
