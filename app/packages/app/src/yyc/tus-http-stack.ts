/**
 * Wraps a `tus-js-client` `HttpStack` so relative `Location` headers (e.g. `/api/assets/uploads/<id>`)
 * resolve against the endpoint's origin before `tus-js-client` hands them to `new URL(location, endpoint)`.
 *
 * React Native's URL implementation concatenates relative paths onto the endpoint path instead of replacing
 * the path from root (`https://host/api/assets/uploads` + `/api/assets/uploads/<id>` ->
 * `https://host/api/assets/uploads/api/assets/uploads/<id>` -> 404). Resolving root-relative `Location`
 * headers against the endpoint origin here fixes both chat and project tus uploads on iOS and Android.
 */

export interface TusHttpResponse {
  getStatus(): number;
  getHeader(header: string): string | undefined;
  getBody(): string;
  getUnderlyingObject(): unknown;
}

export interface TusHttpRequest {
  getMethod(): string;
  getURL(): string;
  setHeader(header: string, value: string): void;
  getHeader(header: string): string | undefined;
  setProgressHandler(handler: (bytesSent: number) => void): void;
  send(body?: unknown): Promise<TusHttpResponse>;
  abort(): Promise<void>;
  getUnderlyingObject(): unknown;
}

export interface TusHttpStack {
  createRequest(method: string, url: string): TusHttpRequest;
  getName(): string;
}

export function resolveTusLocationHeader(
  endpoint: string,
  location: string | undefined,
): string | undefined {
  if (!location) return location;
  if (/^https?:\/\//i.test(location)) return location;
  if (!location.startsWith("/") || location.startsWith("//")) return location;
  const originMatch = endpoint.match(/^(https?:\/\/[^/?#]+)/i);
  if (originMatch) {
    return `${originMatch[1]}${location}`;
  }
  return location;
}

export function wrapTusHttpStack(base: TusHttpStack, endpoint: string): TusHttpStack {
  return {
    getName: () => base.getName(),
    createRequest: (method: string, url: string) => {
      const req = base.createRequest(method, url);
      return {
        getMethod: () => req.getMethod(),
        getURL: () => req.getURL(),
        setHeader: (header: string, value: string) => req.setHeader(header, value),
        getHeader: (header: string) => req.getHeader(header),
        setProgressHandler: (handler: (bytesSent: number) => void) => req.setProgressHandler(handler),
        abort: () => req.abort(),
        getUnderlyingObject: () => req.getUnderlyingObject(),
        send: async (body?: unknown) => {
          const res = await req.send(body);
          return {
            getStatus: () => res.getStatus(),
            getBody: () => res.getBody(),
            getUnderlyingObject: () => res.getUnderlyingObject(),
            getHeader: (header: string) => {
              const value = res.getHeader(header);
              if (header.toLowerCase() === "location") {
                return resolveTusLocationHeader(endpoint, value);
              }
              return value;
            },
          };
        },
      };
    },
  };
}
