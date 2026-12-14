// The Console pages a Hosted Space's menus link to, computed by the App from the
// deployment and the signed-in Account. A Local Deployment has no Console, so
// the App hands null and the menus keep Local Settings and Sign out.
export interface ConsoleLinks {
  account: string;
  spaces: string;
  // Absent when the deployment offers no received-invitation page.
  invitations: string | null;
  // Absent for every Account that is not a Deployment Operator.
  admin: string | null;
}
