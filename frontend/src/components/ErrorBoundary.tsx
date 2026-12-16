import React from 'react';
import { AlertTriangle, RefreshCw } from 'lucide-react';

interface Props {
  children: React.ReactNode;
  section?: string;
}

interface State {
  hasError: boolean;
  message: string;
}

export class ErrorBoundary extends React.Component<Props, State> {
  constructor(props: Props) {
    super(props);
    this.state = { hasError: false, message: '' };
  }

  static getDerivedStateFromError(error: unknown): State {
    return {
      hasError: true,
      message: error instanceof Error ? error.message : 'Unexpected UI error occurred.',
    };
  }

  componentDidCatch(error: unknown): void {
    console.error(`[ErrorBoundary:${this.props.section ?? 'route'}]`, error);
  }

  render() {
    if (this.state.hasError) {
      return (
        <div className="flex min-h-[320px] flex-col items-center justify-center rounded-shell border border-red-500/30 bg-panel p-8 text-center">
          <div className="mb-3 flex h-12 w-12 items-center justify-center rounded-full bg-red-500/15 text-red-400">
            <AlertTriangle className="h-6 w-6" />
          </div>
          <h2 className="text-lg font-bold text-fg">
            Something went wrong{this.props.section ? ` in ${this.props.section}` : ''}
          </h2>
          <p className="mt-1.5 max-w-md text-sm text-muted">{this.state.message}</p>
          <div className="mt-5 flex items-center gap-2">
            <button
              type="button"
              onClick={() => this.setState({ hasError: false, message: '' })}
              className="btn-primary"
            >
              <RefreshCw className="h-4 w-4" /> Try Again
            </button>
            <button
              type="button"
              onClick={() => window.location.reload()}
              className="btn-secondary"
            >
              Reload Page
            </button>
          </div>
        </div>
      );
    }
    return this.props.children;
  }
}
