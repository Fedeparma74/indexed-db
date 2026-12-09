use crate::{
    utils::{err_from_event, str_slice_to_array},
    ObjectStore,
};
use futures_channel::oneshot;
use std::{
    cell::{Cell, RefCell},
    future::Future,
    marker::PhantomData,
    pin::Pin,
    rc::Rc,
    task::{Context, Poll},
};
use web_sys::{
    wasm_bindgen::{closure::Closure, JsCast, JsValue},
    IdbDatabase, IdbRequest, IdbTransaction, IdbTransactionMode,
};

mod runner;
pub(crate) mod unsafe_jar;

pub use runner::{RunnableTransaction, TransactionResult};

/// Wrapper for [`IDBTransaction`](https://developer.mozilla.org/en-US/docs/Web/API/IDBTransaction)
#[derive(Debug)]
pub struct Transaction<Err> {
    sys: IdbTransaction,
    _phantom: PhantomData<Err>,
}

impl<Err> Transaction<Err> {
    pub(crate) fn from_sys(sys: IdbTransaction) -> Transaction<Err> {
        Transaction {
            sys,
            _phantom: PhantomData,
        }
    }

    pub(crate) fn as_sys(&self) -> &IdbTransaction {
        &self.sys
    }

    /// Returns an [`ObjectStore`] that can be used to operate on data in this transaction
    ///
    /// Internally, this uses [`IDBTransaction::objectStore`](https://developer.mozilla.org/en-US/docs/Web/API/IDBTransaction/objectStore).
    pub fn object_store(&self, name: &str) -> crate::Result<ObjectStore<Err>, Err> {
        Ok(ObjectStore::from_sys(self.sys.object_store(name).map_err(
            |err| match error_name!(&err) {
                Some("NotFoundError") => crate::Error::DoesNotExist,
                _ => crate::Error::from_js_value(err),
            },
        )?))
    }
}

/// Helper to build a transaction
pub struct TransactionBuilder {
    db: IdbDatabase,
    stores: JsValue,
    mode: IdbTransactionMode,
    // TODO: add support for transaction durability when web-sys gets it
}

impl TransactionBuilder {
    pub(crate) fn from_names(db: IdbDatabase, names: &[&str]) -> TransactionBuilder {
        TransactionBuilder {
            db,
            stores: str_slice_to_array(names).into(),
            mode: IdbTransactionMode::Readonly,
        }
    }

    /// Allow writes in this transaction
    ///
    /// Without this, the transaction will only be allowed reads, and will error upon trying to
    /// write objects.
    pub fn rw(mut self) -> Self {
        self.mode = IdbTransactionMode::Readwrite;
        self
    }

    /// Actually execute the transaction
    ///
    /// The `transaction` argument defines what will be run in the transaction. Note that due to
    /// limitations of the IndexedDb API, the future returned by `transaction` cannot call `.await`
    /// on any future except the ones provided by the [`Transaction`] itself. This function will
    /// do its best to detect these cases to abort the transaction and panic, but you should avoid
    /// doing so anyway. Note also that these errors are not recoverable: even if wasm32 were not
    /// having `panic=abort`, once there is such a panic no `indexed-db` functions will work any
    /// longer.
    ///
    /// If `transaction` returns an `Ok` value, then the transaction will be committed. If it
    /// returns an `Err` value, then it will be aborted.
    ///
    /// `run` returns once the browser has committed the transaction. If the transaction aborts
    /// instead, `run` returns the transaction's error (for example `Error::QuotaExceeded`), even
    /// when `transaction` returned `Ok`.
    ///
    /// Note that you should avoid sending requests that you do not await. If you do, it is hard
    /// to say whether the transaction will commit or abort, due to both the IndexedDB and the
    /// `wasm-bindgen` semantics.
    ///
    /// Note that transactions cannot be nested.
    ///
    /// Internally, this uses [`IDBDatabase::transaction`](https://developer.mozilla.org/en-US/docs/Web/API/IDBDatabase/transaction).
    // For more details of what will happen if one does not await:
    // - If the `Closure` from `transaction_request` is not dropped yet, then the error will be
    //   explicitly ignored, and thus transaction will commit.
    // - If the `Closure` from `transaction_request` has already been dropped, then the callback
    //   will panic. Most likely this will lead to the transaction aborting, but this is an
    //   untested and unsupported code path.
    pub async fn run<Ret, Err>(
        self,
        transaction: impl AsyncFnOnce(Transaction<Err>) -> crate::Result<Ret, Err>,
    ) -> crate::Result<Ret, Err> {
        let t = self
            .db
            .transaction_with_str_sequence_and_mode(&self.stores, self.mode)
            .map_err(|err| match error_name!(&err) {
                Some("InvalidStateError") => crate::Error::DatabaseIsClosed,
                Some("NotFoundError") => crate::Error::DoesNotExist,
                Some("InvalidAccessError") => crate::Error::InvalidArgument,
                _ => crate::Error::from_js_value(err),
            })?;
        let end = TransactionEnd::watch(&t);
        let result = RefCell::new(None);
        let result = &result;
        let (finished_tx, finished_rx) = futures_channel::oneshot::channel();
        let ret = unsafe_jar::extend_lifetime_to_scope_and_run(
            Box::new(move |()| {
                RunnableTransaction::new(
                    t.clone(),
                    transaction(Transaction::from_sys(t)),
                    result,
                    finished_tx,
                )
            }),
            async move |s| {
                s.run(());
                let _ = finished_rx.await;
                let result = result
                    .borrow_mut()
                    .take()
                    .expect("Transaction finished without setting result");
                match result {
                    TransactionResult::PolledForbiddenThing => {
                        panic!("Transaction blocked without any request under way")
                    }
                    TransactionResult::Done(r) => r,
                }
            },
        )
        .await?;
        // A transaction whose requests all succeeded can still abort when the
        // browser commits it, eg. on a full quota: its result is returned only
        // once it has committed.
        end.committed().await?;
        Ok(ret)
    }
}

/// The end of a transaction, as its `complete` and `abort` events report it
///
/// The event handlers are removed when this is dropped, so that the browser
/// never calls them once they are gone.
struct TransactionEnd {
    transaction: IdbTransaction,
    ended: oneshot::Receiver<bool>,
    _on_complete: Closure<dyn FnMut()>,
    _on_abort: Closure<dyn FnMut()>,
}

impl TransactionEnd {
    /// Listens for the end of `transaction`, which must not have ended yet.
    fn watch(transaction: &IdbTransaction) -> TransactionEnd {
        let (sender, ended) = oneshot::channel();
        let sender = Rc::new(Cell::new(Some(sender)));
        let on_complete = Closure::once({
            let sender = sender.clone();
            move || {
                if let Some(sender) = sender.take() {
                    let _ = sender.send(true);
                }
            }
        });
        let on_abort = Closure::once(move || {
            if let Some(sender) = sender.take() {
                let _ = sender.send(false);
            }
        });
        transaction.set_oncomplete(Some(on_complete.as_ref().unchecked_ref()));
        transaction.set_onabort(Some(on_abort.as_ref().unchecked_ref()));
        TransactionEnd {
            transaction: transaction.clone(),
            ended,
            _on_complete: on_complete,
            _on_abort: on_abort,
        }
    }

    /// Waits for the transaction to end: `Ok` once it has committed, or the
    /// error it was aborted with.
    async fn committed<Err>(mut self) -> crate::Result<(), Err> {
        match (&mut self.ended).await {
            Ok(true) => Ok(()),
            _ => Err(match self.transaction.error() {
                Some(err) => crate::Error::from_dom_exception(err),
                None => crate::Error::TransactionAborted,
            }),
        }
    }
}

impl Drop for TransactionEnd {
    fn drop(&mut self) {
        self.transaction.set_oncomplete(None);
        self.transaction.set_onabort(None);
    }
}

struct FakeFuture<'a, T> {
    watching: &'a RefCell<Option<T>>,
}

impl<'a, T> FakeFuture<'a, T> {
    fn new(watching: &'a RefCell<Option<T>>) -> FakeFuture<'a, T> {
        FakeFuture { watching }
    }
}

impl<'a, T> Future for FakeFuture<'a, T> {
    type Output = T;

    fn poll(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<T> {
        // Don't do this at home! This only works thanks to our unsafe jar polling regardless of the waker
        match self.watching.borrow_mut().take() {
            None => Poll::Pending,
            Some(r) => Poll::Ready(r),
        }
    }
}

pub(crate) async fn transaction_request(req: IdbRequest) -> Result<JsValue, JsValue> {
    let result = Rc::new(RefCell::new(None));

    // Keep the callbacks alive until execution completed
    let _callbacks = runner::add_request(req, &result);

    match FakeFuture::new(&result).await {
        Ok(evt) => {
            let result = evt.target()
                .expect("Trying to parse indexed_db::Error from an event that has no target")
                .dyn_into::<web_sys::IdbRequest>()
                .expect("Trying to parse indexed_db::Error from an event that is not from an IDBRequest")
                .result()
                .expect("Failed retrieving the result of successful IDBRequest");
            Ok(result)
        }
        Err(evt) => Err(err_from_event(evt)),
    }
}

#[cfg(test)]
mod tests {
    use crate::{Error, Factory};
    use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};
    use web_sys::js_sys::JsString;

    wasm_bindgen_test_configure!(run_in_browser);

    #[wasm_bindgen_test]
    async fn a_transaction_aborted_after_its_last_request_fails_to_run() {
        const DATABASE_NAME: &str = "a_transaction_aborted_after_its_last_request_fails_to_run";

        let factory = Factory::get().unwrap();
        factory.delete_database(DATABASE_NAME).await.unwrap();
        let db = factory
            .open::<()>(DATABASE_NAME, 1, async move |evt| {
                evt.build_object_store("objects").create()?;
                Ok(())
            })
            .await
            .unwrap();

        let outcome = db
            .transaction(&["objects"])
            .rw()
            .run::<_, ()>(async move |t| {
                t.object_store("objects")?
                    .put_kv(&JsString::from("key"), &JsString::from("value"))
                    .await?;
                // Every request succeeded, and the transaction aborts as it ends.
                t.as_sys().abort().unwrap();
                Ok(())
            })
            .await;
        assert!(
            matches!(outcome, Err(Error::TransactionAborted)),
            "{outcome:?}"
        );

        let stored = db
            .transaction(&["objects"])
            .run::<_, ()>(async move |t| {
                t.object_store("objects")?.get(&JsString::from("key")).await
            })
            .await
            .unwrap();
        assert!(stored.is_none(), "{stored:?}");
    }
}
