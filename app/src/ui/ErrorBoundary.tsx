import { Component, type ErrorInfo, type ReactNode } from "react";

/** Last line of defence: an unexpected error shows a calm message instead of a blank window. */
export class ErrorBoundary extends Component<{ children: ReactNode }, { error: Error | null }> {
  state = { error: null as Error | null };

  static getDerivedStateFromError(error: Error) {
    return { error };
  }

  componentDidCatch(error: Error, info: ErrorInfo) {
    console.error("Archivist UI error", error, info.componentStack);
  }

  render() {
    if (!this.state.error) return this.props.children;
    return (
      <div className="crash" role="alert">
        <h1>Something went wrong</h1>
        <p>Archivist hit an unexpected problem showing this screen. Your files and library are safe.</p>
        <button type="button" className="btn btn--primary btn--md" onClick={() => window.location.reload()}>
          Reload
        </button>
        <pre className="crash__detail">{String(this.state.error.message || this.state.error)}</pre>
      </div>
    );
  }
}
