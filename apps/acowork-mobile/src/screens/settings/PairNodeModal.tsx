/**
 * Scan an Android node's pairing QR and hand it its Gateway credential.
 *
 * The counterpart of the Desktop-QR login ([`ScanModal`]): same camera loop and
 * `jsQR` decode, but the payload is the node's `acowork://pair?...` deep link
 * (`lib/nodePairing.ts`). One scan does both halves — mint a token bound to
 * that node and push it to the node over the LAN — so an Android host without a
 * camera never needs a keyboard, a clipboard, or a second screen.
 *
 * Anything that is not a node pairing link is ignored and the loop keeps
 * scanning, exactly like the login scanner.
 */
import { useEffect, useRef, useState, type CSSProperties } from 'react'
import jsQR from 'jsqr'
import { mintNodeEnrollmentToken } from '../../lib/api'
import { NodePairError, pairNode, parseNodePairUrl } from '../../lib/nodePairing'
import { useAuthStore } from '../../stores/authStore'
import { useT } from '../../i18n/useT'

const overlay: CSSProperties = {
  position: 'fixed',
  inset: 0,
  background: '#000',
  display: 'flex',
  flexDirection: 'column',
  zIndex: 1000,
}

export function PairNodeModal({ onClose }: { onClose: () => void }) {
  const t = useT()
  const videoRef = useRef<HTMLVideoElement | null>(null)
  const canvasRef = useRef<HTMLCanvasElement | null>(null)
  const [msgKey, setMsgKey] = useState('scan.starting')
  const [detail, setDetail] = useState('')
  const [failed, setFailed] = useState(false)
  const [done, setDone] = useState(false)

  const onCloseRef = useRef(onClose)
  onCloseRef.current = onClose

  useEffect(() => {
    let raf = 0
    let stream: MediaStream | null = null
    let cancelled = false

    const stop = () => {
      cancelled = true
      cancelAnimationFrame(raf)
      stream?.getTracks().forEach((tr) => tr.stop())
    }

    const begin = async () => {
      try {
        stream = await navigator.mediaDevices.getUserMedia({
          video: { facingMode: { ideal: 'environment' } },
          audio: false,
        })
      } catch {
        setMsgKey('scan.cameraDenied')
        setFailed(true)
        return
      }
      const v = videoRef.current
      if (!v || cancelled) return
      v.srcObject = stream
      try {
        await v.play()
      } catch {
        /* autoplay can be blocked; the decode loop still reads frames */
      }
      setMsgKey('nodepair.aim')

      const loop = () => {
        if (cancelled) return
        const vid = videoRef.current
        const cvs = canvasRef.current
        if (vid && cvs && vid.readyState >= 2 && vid.videoWidth > 0) {
          const ctx = cvs.getContext('2d', { willReadFrequently: true })
          if (ctx) {
            cvs.width = vid.videoWidth
            cvs.height = vid.videoHeight
            ctx.drawImage(vid, 0, 0, cvs.width, cvs.height)
            const img = ctx.getImageData(0, 0, cvs.width, cvs.height)
            const code = jsQR(img.data, img.width, img.height, { inversionAttempts: 'dontInvert' })
            const target = code?.data ? parseNodePairUrl(code.data) : null
            if (target) {
              // The node's secret is single-use: stop reading frames before the
              // two network round-trips, there is nothing left to scan.
              stop()
              const gateway = useAuthStore.getState().baseUrl
              setMsgKey('nodepair.minting')
              void pairNode(target, gateway, (nodeId) => mintNodeEnrollmentToken(nodeId))
                .then(() => {
                  setMsgKey('nodepair.ok')
                  setDone(true)
                })
                .catch((e: unknown) => {
                  const reason = e instanceof NodePairError || e instanceof Error ? e.message : String(e)
                  setMsgKey('nodepair.fail')
                  setDetail(reason)
                  setFailed(true)
                })
              return
            }
          }
        }
        raf = requestAnimationFrame(loop)
      }
      loop()
    }

    void begin()
    return stop
  }, [])

  return (
    <div style={overlay}>
      <video
        ref={videoRef}
        playsInline
        muted
        style={{ flex: 1, width: '100%', objectFit: 'cover', opacity: failed ? 0.15 : 1 }}
      />
      <canvas ref={canvasRef} style={{ display: 'none' }} />
      <div style={{ padding: 20, textAlign: 'center', color: '#fff' }}>
        <div style={{ fontSize: 15, textAlign: 'center', marginBottom: 16, lineHeight: 1.5 }}>
          {t(msgKey)}
          {detail ? <div style={{ opacity: 0.75, fontSize: 13, marginTop: 6 }}>{detail}</div> : null}
        </div>
        <button
          type="button"
          onClick={() => onCloseRef.current()}
          style={{
            display: 'block',
            width: '100%',
            padding: 12,
            borderRadius: 8,
            border: 'none',
            background: failed || done ? '#333' : 'rgba(255,255,255,0.18)',
            color: '#fff',
            fontSize: 15,
          }}
        >
          {failed || done ? t('scan.back') : t('scan.cancel')}
        </button>
      </div>
    </div>
  )
}
