//! The [`make_lambda_runtime!`] macro and its `default_flush_tracer` helper.
//!
//! [`make_lambda_runtime!`] generates a complete `#[tokio::main] async fn main()`
//! that wires together telemetry initialisation, optional SDK client singletons,
//! and the Lambda runtime.
//!
//! [`make_lambda_runtime!`]: crate::make_lambda_runtime

use opentelemetry_sdk::trace::SdkTracerProvider;

/// Flushes the given [`SdkTracerProvider`], logging the outcome.
///
/// Called by the [`make_lambda_runtime!`]-generated flush closure after each invocation.
#[doc(hidden)]
pub fn default_flush_tracer(tracer_provider: &SdkTracerProvider) {
    match tracer_provider.force_flush() {
        Ok(_) => {
            log::info!("TracingProviderFlusher: Flushed tracing provider");
        }
        Err(e) => {
            log::warn!("Could not flush tracing provider: {e}");
        }
    }
}

/// Forces the AWS-LC PRNG to seed itself during the Lambda Init phase.
///
/// Called by the [`make_lambda_runtime!`]-generated `main()`. See the README
/// [Cold Start Performance](https://github.com/RustyServerless/awssdk-instrumentation#cold-start-performance)
/// section.
#[doc(hidden)]
pub fn init_aws_lc_prng() {
    let _ = aws_lc_rs::rand::fill(&mut [0u8; 8]);
}

/// Generates a complete `#[tokio::main] async fn main()` for a Lambda function.
///
/// This macro wires together:
/// - telemetry initialisation,
/// - optional AWS SDK client singletons with automatic operation-span generation,
/// - Lambda runtime with a [`TracingLayer`] applied.
///
/// It is the recommended entry point for Lambda functions.
///
/// # Syntax
///
/// ```text
/// make_lambda_runtime!(
///     handler
///     [, extra_init_code = { ... }]
///     [, trigger = OTelFaasTrigger::Variant]
///     [, telemetry_init = my_telemetry_init_fn]
///     [, sdk_client_interceptor = CustomInterceptor::new()]
///     [, lambda_layer_instrumentor = CustomInstrumentor]
///     [, client_fn() -> SdkClientType]*
/// );
/// ```
///
/// All parameters after `handler` are optional and can appear in any order;
/// each named parameter can appear at most once:
///
/// - **`handler`** *(required)* — path to the async handler function.
/// - **`extra_init_code`** — arbitrary code delimited in {} that will be executed
///   in `main()` just before the Lambda runtime and after every other generated
///   initialization steps.
/// - **`trigger`** — the [`OTelFaasTrigger`] variant for the `faas.trigger`
///   attribute. Defaults to [`OTelFaasTrigger::default`].
/// - **`telemetry_init`** — a custom telemetry init function with signature
///   `fn() -> SdkTracerProvider`. Defaults to [`default_telemetry_init`].
/// - **`sdk_client_interceptor`** — the [`Intercept`] type to use instead of [`DefaultInterceptor`] for AWS SDK clients,
///   typically an explicit [`TracingInterceptor`] or [`OtelInterceptor`].
/// - **`lambda_layer_instrumentor`** — the [`Instrumentor`] of the [`TracingLayer`]
///   to use instead of [`DefaultInstrumentor`], typically [`TracingInstrumentor`] or [`OtelInstrumentor`].
/// - **`client_fn() -> SdkClientType`** — zero or more SDK client declarations.
///   Each generates a `OnceLock`-backed accessor that returns the AWS SDK client
///   with an interceptor type implementing [`Intercept`] pre-attached that will generate
///   appropriate spans. Every declared client is created in `main()` before
///   `extra_init_code` runs, so its construction cost is paid during the Lambda
///   Init phase rather than the first invocation. Declaring at least one client
///   also seeds the AWS-LC PRNG in `main()`; see [Cold Start Performance].
///
/// # Prerequisites
///
/// `tokio` must be a direct dependency of your crate. Lambda functions in Rust
/// need `tokio` anyway.
///
/// # Examples
///
/// Minimal usage — just the handler:
///
/// ```no_run
/// use awssdk_instrumentation::lambda::{LambdaError, LambdaEvent};
/// use serde_json::Value;
///
/// async fn handler(event: LambdaEvent<Value>) -> Result<Value, LambdaError> {
///     Ok(event.payload)
/// }
///
/// awssdk_instrumentation::make_lambda_runtime!(handler);
/// ```
///
/// With a DynamoDB client and a datasource trigger:
///
/// ```no_run
/// # mod private {
/// use awssdk_instrumentation::lambda::{LambdaError, LambdaEvent, OTelFaasTrigger};
/// use serde_json::Value;
///
/// async fn handler(event: LambdaEvent<Value>) -> Result<Value, LambdaError> {
///     let _client = dynamodb_client();
///     Ok(event.payload)
/// }
///
/// awssdk_instrumentation::make_lambda_runtime!(
///     handler,
///     trigger = OTelFaasTrigger::Datasource,
///     dynamodb_client() -> aws_sdk_dynamodb::Client
/// );
/// # }
/// # fn dynamodb_client() {}
/// # fn aws_sdk_config() {}
/// # fn main() {}
/// ```
///
/// [`DefaultTracingLayer`]: crate::lambda::layer::DefaultTracingLayer
/// [`OTelFaasTrigger`]: crate::lambda::OTelFaasTrigger
/// [`OTelFaasTrigger::default`]: crate::lambda::OTelFaasTrigger::default
/// [`default_telemetry_init`]: crate::init::default_telemetry_init
/// [`Intercept`]: aws_smithy_runtime_api::client::interceptors::Intercept
/// [`DefaultInterceptor`]: crate::interceptor::DefaultInterceptor
/// [`TracingInterceptor`]: crate::interceptor::tracing::TracingInterceptor
/// [`OtelInterceptor`]: crate::interceptor::otel::OtelInterceptor
/// [`TracingLayer`]: crate::lambda::layer::TracingLayer
/// [`Instrumentor`]: crate::lambda::layer::Instrumentor
/// [`DefaultInstrumentor`]: crate::lambda::layer::DefaultInstrumentor
/// [`TracingInstrumentor`]: crate::lambda::layer::TracingInstrumentor
/// [`OtelInstrumentor`]: crate::lambda::layer::OtelInstrumentor
/// [`aws_sdk_config_provider!`]: crate::aws_sdk_config_provider
/// [Cold Start Performance]: https://github.com/RustyServerless/awssdk-instrumentation#cold-start-performance
#[macro_export]
macro_rules! make_lambda_runtime {
    // Parsing: each arm consumes one whole parameter, so the recursion depth
    // grows with the number of parameters, not with their token count.
    // A named parameter slot holds `(unset default)` until given, then `(set value)`.
    // Slots before the one an arm works on are spelled out; the rest is `$($state)*`.

    // client_fn() -> SdkClientType
    (
        @parse {
            handler = $handler:tt
            clients = [$($clients:tt)*]
            $($state:tt)*
        }
        $name:ident () -> $client:ty, $($rest:tt)*
    ) => {
        $crate::make_lambda_runtime!(
            @parse {
                handler = $handler
                clients = [$($clients)* $name() -> $client,]
                $($state)*
            }
            $($rest)*
        );
    };

    // extra_init_code
    (
        @parse {
            handler = $handler:tt
            clients = $clients:tt
            extra_init_code = (unset $($default:tt)*)
            $($state:tt)*
        }
        extra_init_code = {$($extra_init_code:tt)*}, $($rest:tt)*
    ) => {
        $crate::make_lambda_runtime!(
            @parse {
                handler = $handler
                clients = $clients
                extra_init_code = (set {$($extra_init_code)*})
                $($state)*
            }
            $($rest)*
        );
    };
    (
        @parse {
            handler = $handler:tt
            clients = $clients:tt
            extra_init_code = (set $($value:tt)*)
            $($state:tt)*
        }
        extra_init_code = $($rest:tt)*
    ) => {
        ::core::compile_error!("make_lambda_runtime!: `extra_init_code` is given more than once");
    };

    // telemetry_init
    (
        @parse {
            handler = $handler:tt
            clients = $clients:tt
            extra_init_code = $extra_init_code:tt
            telemetry_init = (unset $($default:tt)*)
            $($state:tt)*
        }
        telemetry_init = $telemetry_init:path, $($rest:tt)*
    ) => {
        $crate::make_lambda_runtime!(
            @parse {
                handler = $handler
                clients = $clients
                extra_init_code = $extra_init_code
                telemetry_init = (set $telemetry_init)
                $($state)*
            }
            $($rest)*
        );
    };
    (
        @parse {
            handler = $handler:tt
            clients = $clients:tt
            extra_init_code = $extra_init_code:tt
            telemetry_init = (set $($value:tt)*)
            $($state:tt)*
        }
        telemetry_init = $($rest:tt)*
    ) => {
        ::core::compile_error!("make_lambda_runtime!: `telemetry_init` is given more than once");
    };

    // trigger
    (
        @parse {
            handler = $handler:tt
            clients = $clients:tt
            extra_init_code = $extra_init_code:tt
            telemetry_init = $telemetry_init:tt
            trigger = (unset $($default:tt)*)
            $($state:tt)*
        }
        trigger = $trigger:expr, $($rest:tt)*
    ) => {
        $crate::make_lambda_runtime!(
            @parse {
                handler = $handler
                clients = $clients
                extra_init_code = $extra_init_code
                telemetry_init = $telemetry_init
                trigger = (set $trigger)
                $($state)*
            }
            $($rest)*
        );
    };
    (
        @parse {
            handler = $handler:tt
            clients = $clients:tt
            extra_init_code = $extra_init_code:tt
            telemetry_init = $telemetry_init:tt
            trigger = (set $($value:tt)*)
            $($state:tt)*
        }
        trigger = $($rest:tt)*
    ) => {
        ::core::compile_error!("make_lambda_runtime!: `trigger` is given more than once");
    };

    // sdk_client_interceptor
    (
        @parse {
            handler = $handler:tt
            clients = $clients:tt
            extra_init_code = $extra_init_code:tt
            telemetry_init = $telemetry_init:tt
            trigger = $trigger:tt
            sdk_client_interceptor = (unset $($default:tt)*)
            $($state:tt)*
        }
        sdk_client_interceptor = $sdk_client_interceptor:expr, $($rest:tt)*
    ) => {
        $crate::make_lambda_runtime!(
            @parse {
                handler = $handler
                clients = $clients
                extra_init_code = $extra_init_code
                telemetry_init = $telemetry_init
                trigger = $trigger
                sdk_client_interceptor = (set $sdk_client_interceptor)
                $($state)*
            }
            $($rest)*
        );
    };
    (
        @parse {
            handler = $handler:tt
            clients = $clients:tt
            extra_init_code = $extra_init_code:tt
            telemetry_init = $telemetry_init:tt
            trigger = $trigger:tt
            sdk_client_interceptor = (set $($value:tt)*)
            $($state:tt)*
        }
        sdk_client_interceptor = $($rest:tt)*
    ) => {
        ::core::compile_error!("make_lambda_runtime!: `sdk_client_interceptor` is given more than once");
    };

    // lambda_layer_instrumentor
    (
        @parse {
            handler = $handler:tt
            clients = $clients:tt
            extra_init_code = $extra_init_code:tt
            telemetry_init = $telemetry_init:tt
            trigger = $trigger:tt
            sdk_client_interceptor = $sdk_client_interceptor:tt
            lambda_layer_instrumentor = (unset $($default:tt)*)
        }
        lambda_layer_instrumentor = $lambda_layer_instrumentor:ty, $($rest:tt)*
    ) => {
        $crate::make_lambda_runtime!(
            @parse {
                handler = $handler
                clients = $clients
                extra_init_code = $extra_init_code
                telemetry_init = $telemetry_init
                trigger = $trigger
                sdk_client_interceptor = $sdk_client_interceptor
                lambda_layer_instrumentor = (set $lambda_layer_instrumentor)
            }
            $($rest)*
        );
    };
    (
        @parse {
            handler = $handler:tt
            clients = $clients:tt
            extra_init_code = $extra_init_code:tt
            telemetry_init = $telemetry_init:tt
            trigger = $trigger:tt
            sdk_client_interceptor = $sdk_client_interceptor:tt
            lambda_layer_instrumentor = (set $($value:tt)*)
        }
        lambda_layer_instrumentor = $($rest:tt)*
    ) => {
        ::core::compile_error!("make_lambda_runtime!: `lambda_layer_instrumentor` is given more than once");
    };

    // End of parsing, without SDK clients
    (
        @parse {
            handler = [$handler:path]
            clients = []
            extra_init_code = ($extra_init_code_state:ident {$($extra_init_code:tt)*})
            telemetry_init = ($telemetry_init_state:ident $telemetry_init:path)
            trigger = ($trigger_state:ident $trigger:expr)
            sdk_client_interceptor = $sdk_client_interceptor:tt
            lambda_layer_instrumentor = ($lambda_layer_instrumentor_state:ident $lambda_layer_instrumentor:ty)
        }
        $(,)?
    ) => {
        $crate::make_lambda_runtime!(
            @main
            $handler,
            telemetry_init = $telemetry_init,
            trigger = $trigger,
            lambda_layer_instrumentor = $lambda_layer_instrumentor ;
            $($extra_init_code)*
        );
    };

    // End of parsing, with SDK clients
    (
        @parse {
            handler = [$handler:path]
            clients = [$($name:ident() -> $client:ty,)+]
            extra_init_code = ($extra_init_code_state:ident {$($extra_init_code:tt)*})
            telemetry_init = ($telemetry_init_state:ident $telemetry_init:path)
            trigger = ($trigger_state:ident $trigger:expr)
            sdk_client_interceptor = ($sdk_client_interceptor_state:ident $sdk_client_interceptor:expr)
            lambda_layer_instrumentor = ($lambda_layer_instrumentor_state:ident $lambda_layer_instrumentor:ty)
        }
        $(,)?
    ) => {
        $crate::aws_sdk_config_provider!();
        $(
            $crate::aws_sdk_client_provider!($name() -> $client, interceptor = $sdk_client_interceptor);
        )+
        $crate::make_lambda_runtime!(
            @main
            $handler,
            telemetry_init = $telemetry_init,
            trigger = $trigger,
            lambda_layer_instrumentor = $lambda_layer_instrumentor ;
            // Initialize SdkConfig
            sdk_config_init().await;
            // Initialize all SDK client
            $(
                let _ = $name();
            )+
            // Provoke seeding of AWS LC PRNG
            $crate::lambda::macros::init_aws_lc_prng();
            $($extra_init_code)*
        );
    };

    (
        @main
        $handler:path,
        telemetry_init = $telemetry_init:path,
        trigger = $trigger:expr,
        lambda_layer_instrumentor = $lambda_layer_instrumentor:ty ;
        $($code:tt)*
    ) => {
        #[tokio::main]
        async fn main() -> Result<(), $crate::lambda::lambda_runtime::Error> {

            const _: fn() = || {
                fn _test_telemetry_init(_f: fn() -> $crate::opentelemetry_sdk::trace::SdkTracerProvider) {}
                _test_telemetry_init($telemetry_init)
            };
            let tracer_provider = $telemetry_init();

            $($code)*

            $crate::lambda::lambda_runtime::Runtime::new($crate::lambda::lambda_runtime::service_fn($handler))
                .layer(
                    <$crate::lambda::layer::TracingLayer<_, $lambda_layer_instrumentor>>::new(move || {$crate::lambda::macros::default_flush_tracer(&tracer_provider);})
                    .with_trigger($trigger)
                )
                .run()
                .await
        }
    };

    // Entry point
    ($handler:path $(,$($rest:tt)*)?) => {
        $crate::make_lambda_runtime!(
            @parse {
                handler = [$handler]
                clients = []
                extra_init_code = (unset {})
                telemetry_init = (unset $crate::init::default_telemetry_init)
                trigger = (unset $crate::lambda::layer::OTelFaasTrigger::default())
                sdk_client_interceptor = (unset $crate::interceptor::DefaultInterceptor::new())
                lambda_layer_instrumentor = (unset $crate::lambda::layer::DefaultInstrumentor)
            }
            $($($rest)*)? ,
        );
    };
}
