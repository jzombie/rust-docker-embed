import reactLogo from '../assets/react.svg'
import type { RpcStatus } from '../rpc'

export function ChatHeader({ status }: { status: RpcStatus }) {
  return (
    <>
      <div>
        <a href="https://react.dev" target="_blank" rel="noreferrer">
          <img src={reactLogo} className="logo react" alt="React logo" />
        </a>
      </div>
      <h1>Muxio chat, in one Rust binary</h1>
      <p className="read-the-docs">
        Rust service status: <code>{status}</code>. Open this page in a
        second browser or tab and send a message: it appears here live,
        delivered by a server-to-client Muxio RPC call.
      </p>
    </>
  )
}
